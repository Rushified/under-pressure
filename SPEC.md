# Under Pressure (.upa) bitstream specification — UPA1, codec profile 0x05 (libunderpressure 2.4-dev; reads 0x01-0x05)

This document describes the container and frame formats exactly as implemented in `src/` (the reference
implementation is normative where this text is silent). All multi-byte integers are **little-endian**. `uv` = unsigned
LEB128 varint (7 bits per byte, low group first, high bit = continuation, max 63 bits). `zz(v)` = zigzag
(`(v << 1) ^ (v >> 63)`). Bit fields (`BitWriter`) are packed **LSB-first** into bytes.

## 1. File layout

```
[header][index][spatial static blob (optional)][segment 0 branch blobs][segment 1 branch blobs]...
```

Audio is cut into **segments** of `frame_size × frames_per_seg` samples (1 s by default; ~1.02 s at `--level max`).
Every segment is independently decodable (all predictor state resets at segment boundaries), which gives O(1) seek.
Inside a segment each **branch** (tree node) is a separate byte range, so a decoder reads only the branches it needs.

## 2. Header

| Field | Type | Notes |
|---|---|---|
| magic | 4 bytes | `UPA1` |
| version | u16 | 1 |
| reserved | u16 | 0 |
| header_len | u32 | total header bytes (offset of the index) |
| sample_rate | u32 | 1 .. 16,000,000 |
| format | u8 | 1 = int24, 2 = float32, **3 = int16 (v1.2)** |
| profile | u8 | 0x01 (v1.0), 0x02 (v1.1), 0x03 (v1.2), **0x04 (v2.3.1: written by 2.3.1)**, **0x05 (v2.4: section 9)** |
| channels | u16 | 1 .. 4096 |
| frame_size | u32 | samples per frame, 1 .. 2^20 |
| frames_per_seg | u32 | 1 .. 2^16 |
| total_samples | u64 | per channel, ≤ 2^40 |
| nseg | u32 | must equal ceil(total_samples / (frame_size × frames_per_seg)) |
| root_mode | u8 | 0 = downmix, 1 = pair, **2 = mono (v1.2)** |
| root_a, root_b | u16, u16 | pair: the two master channels; mono: 0, 0; downmix: 0xFFFF |
| root_pred | u8 | 1 = Level 2 channel frames may predict from the root |
| n_branches | u32 | 1 .. 8192; branch 0 must be the root |
| branches | n × {kind u8, level u8, channel u16, parent u16, name: u8 len + UTF-8} | kind 0 = root (L1), 1 = channel (L2), 2 = spatial leaf (L3) |
| n_presets | u16 | then n × {name, u16 count, count × u16 channel (0xFFFF = root)} |
| spatial_off, spatial_len | u64, u64 | static spatial blob (0, 0 if none) |
| solve table | profile >= 0x05 only | section 9.1 |

Decoders must reject: unknown version/profile/format; format 3 or root_mode 2 with profile < 3; root_mode > 2;
root_mode 2 with channels ≠ 1; any limit above.

### Sample formats
* **int24 (1)**: signed 24-bit samples carried as i64.
* **int16 (3, v1.2)**: the source is 16-bit PCM. Samples are carried **at 24-bit scale** (`x16 << 8`), so every codec path
  is shared with int24 and the wasted-LSB shift (§5.4) removes the padding. Decoders writing PCM output 16-bit (`x >> 8`);
  APIs that deliver 24-bit PCM may deliver the 24-bit-scale value (the C ABI `upa_format` reports int24 and
  `upa_bits_per_sample` reports 16).
* **float32 (2)**: IEEE-754 bit patterns, coded bit-exactly (§5.6).

## 3. Index

Immediately after the header: for each segment, `u64 offset` of its first branch blob, then for each branch
`u32 length, u32 checksum`. Branch blobs of a segment are contiguous in branch order.

**Checksum**: FNV-1a-style 64-bit hash per frame (`h = (h ^ v) * 0x100000001b3`, start `0xcbf29ce484222325`, over each
decoded sample as u64; int samples sign-extended, float samples as their u32 bits). The root hashes L then R
(mono root: the channel twice). Per-frame hashes are folded:
`s = H0; for h: s = rotl((s ^ h) * P, 17)`; checksum = `(s ^ (s >> 32)) as u32`. Spatial leaves hash their decoded series values.
A mismatch is a hard decode error.

## 4. The tree (levels)

* **Level 1 — root (branch 0)**. Always playable alone as stereo.
  * *pair* (default for 2 channels): master channels root_a / root_b are the root; they have no Level 2 branch.
  * *mono* (v1.2, default for 1 channel): the single channel is the root, coded as one chain; stereo playback is L = R = ch0. No Level 2 branch.
  * The reference encoder's auto choice: 1 ch -> mono, 2..8 ch -> pair (0, 1), > 8 ch or spatial JSON / explicit layout -> downmix.
  * *downmix*: an encoder-side stereo downmix (static pan per channel, optional dynamic object
    pans from the spatial JSON, peak-normalised). For int16 sources it is rounded to multiples of 256. Every master channel then has its own Level 2 branch.
* **Level 2 — channel branches** (kind 1): one master channel each, depending only on the root (when root_pred = 1), never on siblings.
* **Level 3 — spatial leaves** (kind 2): per-segment integer series of object metadata (`src/spatial.rs`).

## 5. Branch blobs and frames

A branch blob is a sequence of frames: `uv length` + frame bytes, one per frame of the segment (the last frame may be short).
Frames of one (branch, segment) form a **chain** decoded in order with a carried context (§5.3).

### 5.1 Root frames
* pair / downmix, int: `[stereo mode u8][uv len_a][frame a][uv len_b][frame b]`, where a/b are int frames and mode
  0 = (L, R), 1 = (L, S), 2 = (R, S), 3 = (M, S) with S = L − R, M = (L + R) >> 1; decode M/S as
  `mid = (M << 1) | (S & 1); L = (mid + S) >> 1; R = (mid − S) >> 1`. Substreams a and b are separate chains.
* float root: same packing, mode 0, float frames.
* **mono root (v1.2)**: each root frame is a plain int frame (or float frame) of channel 0.

### 5.2 Int frame modes (first byte)
| Mode | Meaning |
|---|---|
| 0 | silent frame (all zero), 1 byte |
| 1 | verbatim: n × i32 |
| 2 | v1.0 body (varint coefficients, static rANS) |
| 3 | v1.1 body: packed coefficients, static rANS |
| 4 | v1.1 body: packed coefficients, adaptive-scale rANS |
| 5 | own LPC + multi-tap FIR from the whitened root (L2 only) |
| 6 | LPC + legacy i64 sign-sign LMS cascade (`LMS_PRESETS`) |
| 7 | LPC + SIMD-exact i16 sign-sign LMS cascade (`lms::PRESETS7`) |
| 8 | stateful chain frame (§5.3) |
| **10** | **v1.2 wasted-LSB wrapper (§5.4)** |

**Body** (modes 2–4): `[sel u8: 0 none, 1 root L, 2 root R][uv zz(cc) if sel][order u8 ≤ 32][shift u8 ≤ 30 if order][coefs]`
then the residual. v1.1 coefficients: `[width u8 ≤ 33]` then order × zz(coef) in `width` bits, byte padded.
Reconstruction: residual → (LMS undo, modes 6/7) → LPC restore `x[i] = e[i] + (Σ c[j]·x[i−1−j]) >> shift` (wrapping i64,
warm-up uses the available history) → root add `x[i] += (cc · root_sel[i]) >> 14`.

### 5.3 Mode 8 (stateful chain frame)
`[8][flags][sel][cc?][order shift width coefs]?[r | k<<4][mean uv]?[table]?[uv rans_len][rans][raw bits]`.
flags: b0 reuse previous coefficients, b1 reuse previous rANS table, b2 continue the adaptive-scale accumulator, b3 JX cross FIR (profile 0x04 only, §8.2; must be 0 in 0x01–0x03),
b4–7 LMS preset (0 = none; 1–8 = `PRESETS7`, state carried across frames). The LPC history (last 32 samples, and the root
history for sel > 0) is carried across frames of the chain. Any non-mode-8 frame resets the carried coefficient/table/adapt/LMS state.

### 5.4 Mode 10: wasted-LSB shift (v1.2)
`[10][k u8, 1..23][inner int frame]`. The inner frame (any int mode except 10, possibly mode 8 using the chain context)
codes `x >> k`; any root predictor input is also used as `root >> k` (arithmetic shift). Output: `x = inner << k`.
The reference encoder applies it per (branch, segment) chain with k = number of trailing zero bits common to every sample of
the chain (so every frame in the chain has the same k), e.g. k = 8 for 16-bit audio in a 24-bit container or for format 3.
The chain context holds shifted-domain history. UPA_NO_WASTED=1 disables it in the encoder.

### 5.5 Entropy coding
Zigzagged residuals `u` are split into a symbol (130-symbol alphabet: u < 8 direct; otherwise symbol
`8 + 2(k−3) + bit(k−1)` with k = floor(log2 u)) plus `k−1` raw mantissa bits. Symbols are coded with 32-bit rANS
(12-bit probabilities, L = 2^23, byte renormalisation; encoder writes reversed, decoder starts from 4 big-endian state bytes).
Table: `[lo u8][hi u8]` then 4-bit quantised frequencies per symbol lo..hi (two per byte), normalised to 4096
(`QRAW = 0,1,2,3,5,8,13,23,38,64,108,181,304,512,861,1448`). Adaptive-scale mode: param byte `r | k<<4`, running
mean A (`A += ((u << 4) − A) >> r`, u capped at 2^40), shift `s = max(0, bitlen(A >> 4) − k)`; the table models u >> s and
the raw stream carries the bucket mantissa then the s low bits per sample.

### 5.6 Float frames
Mode 0/1 as int; modes 2–4: `[mode][emax u8][body of the integer part][raw bits]` where each value's integer part is
`±(mantissa|0x800000) >> (emax − e)` and the shifted-out bits (or a zero/escape flag + 32 raw bits) follow. Mode 9 = the
same with one emax per (branch, segment) and a mode-8 chain body: `[9][emax][uv len][int frame][raw bits]`.

## 6. Spatial metadata
The static blob holds the JSON template (numbers replaced by series references), metadata rate and series descriptors
(object, key, channel, decimals, style, length). Each Level 3 leaf blob per segment holds the integer series of that
segment, order-2 predicted and rANS coded. A full decode rebuilds the JSON byte-identically when the source was canonical.
Segment s covers series indices [floor(s·seg·rate/sr), floor((s+1)·seg·rate/sr)), clamped to the series length. Since 2.4 the last
segment's range always ends at the series length, so values past the audio end (such as a final keyframe at t = end) are kept;
earlier encoders dropped them silently. Any file that round-tripped before decodes identically under this rule. A non-canonical
JSON (extra whitespace) decodes as the canonical compact form with equal content.

## 7. Conformance
`conformance/vectors/` holds golden files (native 16-bit stereo, 16-in-24 stereo, 16-bit mono root, 24/48 stereo, 5.1 24/48,
8 ch 24/96, 4 ch float/48) with SHA-256 of the raw decoded PCM in `conformance/SHA256SUMS`; `bash conformance/verify.sh` checks them.

## 8. Profile 0x04 (v2.3.1)
Everything in 0x01-0x03 is unchanged and still decodes; 0x04 adds two root-frame tools (1.2.1 decoders reject 0x04 files at the header):
* **Stereo-root wasted-LSB pre-shift.** The int stereo root mode byte is `smode | (k << 3)` (bits 0-1 = the 5.1 stereo mode, bit 2 must be 0, k <= 23). The substreams code the stereo transform of `(L >> k, R >> k)`; after combining, the decoder outputs `L << k, R << k`. The encoder uses k = trailing zero bits common to L and R over the (root, segment) chain. This removes the redundant parity bit of M = (L + R) >> 1 that 0x03 carried for 16-bit sources (about 1 bit per stereo sample).
* **Float stereo-root chains.** Float stereo root substreams may be mode-9 chains (5.6), one context per substream, reset per segment.
* Encoder (not normative): `--level fast|default|max` picks frame geometry, LMS presets and the root from the input material (16-bit / 24-bit / 32-bit float, channel count, spatial JSON bed); `max` encodes several plans and keeps the smallest file.

### 8.1 Round 2 additions (still profile 0x04)
* **Stereo-root inter-channel prediction.** Root mode byte bit 2 set: substream B is decoded with substream A as its root
  predictor input (`root = [A, A]`, the normal per-frame selector + Q14 gain of 5.2/5.3; inside a mode-10 wrapper A is shifted too).
  B therefore depends on A of the same frame; the encoder keeps it only when it codes smaller.
* **root_mode 3 = int24 downmix root of a float32 file.** The Level 1 downmix is carried as an int stereo chain (24-bit grid,
  1.0 -> 2^23, attenuated only if the mix would clip; `--root-bits 16` puts it on a 16-bit grid). Decoders output the root as
  f32 = v / 2^23. root_pred may be 1: Level 2 float chains then use the root as predictor input in their integer-part domain,
  `r * 2^(127 - emax)` (left shift, capped at 40) or `r >> (emax - 127)`, per (branch, segment) emax.
* Encoder: the stereo mode is probe-coded (v1.3.1 search, run on the pre-shifted signal); max fully codes probe + estimate modes and
  every frame geometry {170.7, 85.3, 20} ms, with the plans running concurrently.

### 8.2 Round 3 additions (still profile 0x04)
* **LMS presets 9–15.** `lms::PRESETS7` gains seven deeper/finer cascades (indices 9–15, e.g. 2048/1024-tap Q15–Q16 first stages); mode-8 b4–7 may now be 1–15. Files of profile 0x01–0x03 only use 1–8.
* **JX joint cross-channel predictor (mode-8 b3).** Only in a frame that has a root (an L2 channel, or root substream B with xpred). When b3 is set, b0 must be 0 and sel must be 0. After the own coefficients come `xsel u8` (1 = root L/A, 2 = root R, 3 = both, §8.3), `K u8` (1–32) and `pack_coefs(K)` cross coefficients d. Using the frame's shift `sh`, the signal is restored as
  `x[i] = res[i] + ((Σ_{j<p} c[j]·x[i−1−j] + Σ_{j<K} d[j]·a[i−j]) >> sh)`, where `a` is the selected root channel (its current sample is included). Lags reaching before the frame use the carried 32-sample histories (own LPC history and the root tail). A lag before the start of the chain is skipped. The sum wraps as i64, and the LMS cascade is undone first, as for normal frames. The coefficients become the "previous coefficients" for b0.
* Encoder (not normative): per frame, the encoder solves own lags 1..p (p = clamp(LPC order, 8, 32)) jointly with K = 16 root lags by least squares, quantizes them at Q(sh) with max |coef| ≤ 2^14, and keeps them when the estimated cost plus side info beats the selector/gain path. When JX is on, all four stereo pairings are coded with the xpred variant. `UPA_JX_TAPS=0` disables JX, and `UPA_JX_TAPS=n` sets K.

### 8.3 Round 4 additions (still profile 0x04)
* **JX with both root channels (xsel = 3).** `xsel` may now be 3. Then K applies to each root channel, and two `pack_coefs(K)` arrays follow: d_L first, then d_R. The prediction sum adds both cross terms, `Σ_{j<K} dL[j]·L[i−j] + Σ_{j<K} dR[j]·R[i−j]`, before the `>> sh`. Everything else is as in §8.2. The encoder tries xsel 3 with K/2 taps per channel on L2 channels that have two distinct root channels (surround and spatial files, e.g. the #100 beds).
* Encoder (not normative): JX is turned off for mono input and, except at `max`, for 24-bit int input, where it showed no gain. The stereo pairing search under JX uses a mask: `fast` and `default` code the probed mode plus modes 2 (R, then S|R) and 3 (M, then S|M); `max` codes all four. `UPA_JX_PAIRS=<bitmask>` overrides the mask. The JX dot products use AVX2 / NEON / WASM SIMD128 kernels whenever every value fits in i32. Each lane sums i32×i32 products as wrapping i64, so the result is bit-identical to the scalar path. `UPA_NO_AVX2` / `UPA_NO_NEON` force the scalar path.

### 8.4 Round 5 additions (still profile 0x04)
* **Magnitude-adaptive LMS stages (mu < 0).** A `PRESETS7` stage with negative mu uses m = −mu. The adapt value stored for each new history sample x is sgn(x)·m·s, where s = 4 if |x| > 3·avg, 2 if |x| > ⌊4·avg/3⌋, 1 if x ≠ 0, and 0 otherwise. avg is a per-stage i64 that starts at 0 and is updated as avg += trunc((|x| − avg)/16). The weight update for the sample is applied first (w += sgn(e)·a, wrapping i16, as before). Then the adapt values of the history samples 1, 2 and 8 positions older than x are halved with an arithmetic shift. avg and the adapt values are carried across mode-8 frames together with the weights and history. Stages with mu ≥ 0 are unchanged.
* **Presets 12, 14 and 15 are redefined** (profile 0x04 was unreleased): 12 = (512,14,−8),(32,10,−8),(16,10,−8); 14 = (1024,15,−8),(256,13,−8),(32,10,−8),(16,11,−8); 15 = (2048,16,−8),(512,14,−8),(32,10,−8),(16,11,−8).
* Encoder (not normative): `max` searches presets 1–15. (Round 6: the long magnitude-adaptive presets are `max`-only; `fast`/`default` use presets 1–8 as in round 4, for decode speed.)
* Encoder (not normative): `max` also tries a 4 s chain plan (170.7 ms frames × 24 per segment) for int and stereo material.

### 8.5 Round 6 additions (still profile 0x04)
* **Frame mode 12: sparse values.** Layout: `[12][flags u8: b0 = new table, other bits 0][if b0: uv count (1–4096), uv zz(v0), then count−1 × uv (v_i − v_{i−1} − 1)][range-coder bytes]`. The table is the sorted list of distinct sample values. Each sample is an index into the table, coded with an adaptive binary range coder in the LZMA style: 32-bit range, 11-bit probabilities starting at 1024, adaptation shift 3, a 5-byte flush per frame, and the decoder primes itself with 5 bytes, reading 0 past the end. For each sample:
  1. A bit "index == previous index" is coded, with context = the last two such bits.
  2. If that bit is 0, the index is coded MSB-first as a binary tree of B = max(1, ceil(log2(count))) bits, with tree context = previous index >> max(0, B − 8).
  
  The probabilities, previous index and flag history carry across the mode-12 frames of one chain. The first frame (b0 = 1) resets them, and the previous index starts at 0. The decoded samples also feed the chain's LPC history.
* Encoder (not normative): a chain is coded in mode 12 when it has ≤ 4096 distinct values, at least 4 samples per value, and the result is smaller than the normal chain. `UPA_NO_SPARSE=1` disables it.
* Encoder (not normative): the JX least-squares fit uses every 2nd sample at `fast`/`default` and every sample at `max`. `UPA_JX_STRIDE` overrides this.
* **Preset 13 is redefined** (round 6): (256,13,−8),(32,10,−8),(16,11,−8), a medium magnitude-adaptive cascade. 16-bit `fast`/`default` add it; the 512–2048-tap presets 12, 14 and 15 stay `max`-only.

### 8.6 Round 9 additions (still profile 0x04)
* Encoder (not normative): at `max`, **mono and multichannel** input (channels == 1 or channels > 2) additionally tries long / whole-file segment plans:
  (170.7 ms frames × 60 per segment), (170.7 ms × 4000), (20 ms × 500), (20 ms × 30000) and (85.3 ms × 700), each with the full LMS preset search. The smallest plan wins,
  so `max` never trails its previous result. Stereo input and the `fast`/`default` presets are unchanged. `UPA_NO_LONGSEG=1` disables the extra plans.
  This is an encoder-only change: **the format is unchanged** (only `frames_per_seg` in the header may be larger, which existing decoders already read).
  Measured on the fast subset at `max`: mono #79 −0.028, #82 −0.722 points; 5.1 #94 −0.092 points.
* Encoder (not normative, v2.4 refinement): **multichannel float32** input (float32 and channels > 2) no longer adds these five
  long / whole-file segment plans at `max` or `ultra`. On 7.2.4 #100 (13 ch f32) the long-segment plans never won: they came out
  0.8–2.9 MB larger than the winning 20 ms × 50 plan and each used 2.5–2.7 GB RSS. Skipping them leaves the output byte-identical:
  #100 excerpt (30 s) `max` encode 214.98 → 72.94 s (−66 %), peak RSS 7,217.7 → 436.9 MB (−94 %); `ultra` 243.54 → 84.72 s (−65 %),
  4,789.0 → 555.1 MB (−88 %); both 132,959,982 B (44.391 %) before and after, bit-exact. Mono and integer multichannel input keep the
  long-segment plans (t079, t082, t094 and leadme128 unchanged). `UPA_LONGSEG_FLOAT=1` restores the old plans for multichannel float32.
  Decode note: longer segments mean fewer independently decodable segments, so multithreaded decode can be slower (e.g. a whole-file segment).


## 9. Profile 0x05 (v2.4, branch v2.4-dev; not released)
Everything in 0x01-0x04 is unchanged and still decodes. A 2.4 encoder writes 0x05 only when a file uses a 0x05 tool; otherwise it writes 0x04.
2.3.1 decoders reject 0x05 files at the header ("unsupported codec profile").

### 9.1 Root-solved Level 2 channels
A downmix root (root_mode 0 or 3) is a known linear mix of the channels, so it carries about two channels of information that the
Level 2 branches would otherwise code again. In 0x05 up to two Level 2 channels are **solved** from it.
* **Header**: after spatial_off / spatial_len, `n_solve u16` (0..channels), then per entry `channel u16, side u8` (0 = root L, 1 = root R,
  2 = partner entry, 9.4; 3 = joint two-side root solve `a*L + b*R`), for side 3 only `a_q i32, b_q i32` (Q24 root-side weights), and `channels x gq i32` (Q24 gains). At most two entries have side != 2. Decoders must reject: side > 3; for side != 2 entries: channel >= channels, gq[channel] = 0, side 3 with a_q = b_q = 0, a channel that is not a Level 2
  channel branch, a root_mode other than 0/3, root_pred = 0, two entries with the same channel or side, and (two root-solve entries) gq0[channel1] != 0
  (the first entry must not depend on the second).
* **Solved signal** for entry (c, side, gq) over a segment, with D = the decoded root substream of that side and x_k the decoded samples of
  every other channel (k != c, gq[k] != 0; the first entry's solved channel counts as decoded for the second entry):
  For side 3, `D = (a_q * 2^-24) * D_L + (b_q * 2^-24) * D_R` (evaluated in IEEE-754 binary64, then scaled by `2^-E`).
  `a = D * 2^-E - sum_k (gq[k] * 2^-24) * x_k`, `s = round(a / (gq[c] * 2^-24) * 2^F)`, evaluated in IEEE-754 binary64 with one rounding per
  operation, k ascending, no fused multiply-add (E = 23, F = 16 for float32 files; E = 0, F = 0 for integer files; float x_k that are NaN/Inf count as 0;
  round = half away from zero; a non-finite s is 0; s is clamped to +-4e18). Products are exact in binary64 (|gq| < 2^31, |x| < 2^25)
  and the operation order is fixed, so every conforming platform computes the same s.
* **Use**: the solved channel's frames are decoded exactly as an L2 channel whose root predictor input is `[s, s]` (both root slots, 5.2/5.3/8.2-8.3).
  Float32 files map s into the chain's integer-part domain as `s * 2^(127 - emax - F)` (left shift capped at 40, right shift capped at 63),
  i.e. the 8.1 root mapping on a 2^-(23+F) grid.
* **Decode order**: per segment, every non-solved channel first, then the solved entries in table order. Decoding a solved channel needs the
  root and every Level 2 channel (selection decode expands accordingly).
* Encoder (not normative): used when the root is a static-gain downmix (no dynamic object pans) and the chains are stateful. gq[k] = round(g_k * master * 2)
  for float files (D ~ sum g_k * master * x_k on the int24 grid), round(g_k * master * 2^24) for integer files. The pair is chosen to maximise
  sum ln(rms_c * g_c) under the ordering rule. `UPA_NO_SOLVE=1` disables it.
  Measured (#100 7.2.4 f32 192 kHz, 30 s excerpt): default 48.974 -> 44.805 % (-0.071 pt more to 44.734 % with side 3), max 48.696 -> 44.570 %; full length default 52.286 -> 47.962 %
  (WavPack -hhx6 50.725 %). Side 3 (joint 2x2 root-solve, eliminating the second solved channel from `a*L + b*R`) enables solving two channels on static downmix roots where every channel contributes to both L and R (e.g. default +-30 deg pan layout, where side 0/1 alone solved only 1 channel): `u48_30s_16ch` f32 default 46.742 -> 44.081 % (-2.661 pt), `u48_30s_32ch` f32 default 49.356 -> 48.304 % (-1.052 pt), `t100` 30 s without spatial JSON default 46.813 -> 44.628 % (-2.184 pt), `lm16` int24 downmix default 43.068 -> 39.369 % (-3.699 pt). `UPA_NO_SOLVE22=1` disables side 3.

### 9.2 Encoder memory budget (not normative)
At `max` the encoder runs several plans and keeps the smallest. Since 2.4 each plan has an estimated working set (input batch + per-thread chain
buffers + output) and starts only when it fits next to the running ones within UPA_MEM_MB (default 80% of MemAvailable); the smallest plan always
runs. Plans keep the 2.3.1 thread split, so with enough memory the schedule and speed are unchanged. The bitstream is unaffected, and so are
the bytes, unless a plan alone exceeds the budget and is skipped.
Measured: #100 full length (13 ch f32 192 kHz, 90 s) at 4 threads: 429,372,383 bytes, 852 s, 11.0 GB peak, all plans concurrent
(2.3.1-style schedule: 927 s). t093 with UPA_MEM_MB=4000: 167,554,422 bytes (identical), peak RSS 7.78 GB -> 3.80 GB, 1315 s.

### 9.3 Decoder implementation notes (not normative)
The x86 AVX2 / AVX-512BW decoder undoes LMS stages with register-resident kernels (including 4-tap scalar-register and AVX-512BW 256/512-tap kernels, see CHANGELOG 2.4.0-dev). They use the same wrapping i16 weight
and wrapping i32 dot arithmetic as section 5 (wrapping sums are order-independent), so output is identical to the scalar, SSE2, NEON and
WASM paths; tests/lms_simd.rs and verify_v24.sh check this.

The LPC restore runs a per-order specialised loop (orders 1-32) with the same wrapping i64 sums, so output is unchanged (UPA_NO_RESTFIX=1 = generic loop).

The stateful frame decoder reads the rANS symbols and the adapt raw bits in one fused loop with a per-thread cached slot table and branchless
renormalisation while 4 bytes remain; values and error conditions for valid streams are unchanged (UPA_NO_FUSE=1 = separate loops).

PCM output is interleaved in 256-sample time tiles (no format effect).

JX cross-FIR restore uses a whole-frame AVX2 loop with precomputed aux sums and register-resident coefficients for orders 8 and 16 (UPA_NO_AVX2=1 = scalar); BitReader keeps its <= 56-bit fast path inline with a cold byte-wise tail.

### 9.4 Partner-predicted Level 2 channels (side 2)
A stem split into L/R files, a doubled mic or an object and its bus often predict each other much better than the root does. A **partner
entry** (channel c, side 2, gq) predicts Level 2 channel c from one or two other Level 2 channels: p, the only index with gq[p] = 1, and
optionally q, the only index with gq[q] = 2 (all other gq values 0, gq[c] = 0; any other value is rejected).
* **Rules** (decoders must reject otherwise): integer or float32 formats, root_pred = 1, c and p are Level 2 channel branches, p is not the channel
  of any solve entry (depth 1), c appears in one entry only, and every side 2 entry precedes every side 0/1 entry in the table.
* **Use**: channel c's frames decode as in 9.1 with root predictor input [x_p, x_p] (one partner) or [x_p, x_q] (two partners, slot L = p,
  slot R = q), replacing [L, R] for that channel. Every partner must satisfy the rules above (Level 2, not itself a solve target).
* **Float32 partners**: the partner signals are the partners' decoded f32 samples mapped onto the float solved-signal grid
  of 9.1: s = round(v * 2^(23+SOLVE_FRAC_F32)) = round(v * 2^39), computed in binary64, halves away from zero; non-finite samples
  give 0; results are clamped to +-4e18. A float32 file can only carry partner entries when its root is the int24 downmix root
  (root_mode 3), since root_pred requires that root for float32.
* **Decode order**: non-solved channels, then entries in table order (partner entries first; a root-solved channel's signal reads every
  other channel, partner targets included). Selective decode of c also needs its partner branches (and the root when root_pred); unlike 9.1 it does not
  need every channel.
* Encoder (not normative): on 3 probe windows of 1 s of second-difference signals, E_root = residual energy of c after least squares on
  the two root signals (pair root: the root channels; downmix: the static downmix gains), E_p = |c|^2 (1 - rho_cp^2);
  gain = 0.5 log2(E_root / E_p) bits/sample. Directed pairs with gain >= 0.25 (UPA_PARTNER_MIN) are taken greedily by gain, keeping depth 1.
  O(N^2) pre-screen over 3 s of samples. On by default for integer and float32 files with >= 4 channels and stateful chains; UPA_NO_PARTNER=1 disables it.
  Measured (default preset, same build): leadme128_60s (128 ch int24 48 kHz, pair root) 45.205 -> 42.461 % (61 partners), decode 1t 33.2 -> 32.4 s,
  8t 6.66 -> 6.10 s; 6-ch gauntlet tracks t088-t099: t095 53,395,696 -> 46,645,082 B (-6.1 points), t094 63,460,076 -> 63,156,011 B,
  the other ten unchanged (no pair passed the threshold). A threshold of 0 found more wins (t097 -5 %) but also losses (t092 +0.6 %), so 0.25 is kept.
  A correlation-only rule (no root comparison) lost up to +1.9 % (t093) because a partner replaces the root input.
  Float32 (default preset, same build, partners off -> on): #100 (13 ch f32 192 kHz) 430,967,718 B 47.962 % -> 426,150,072 B
  47.426 % (-0.54 pt, 2 partner entries), decode 1t 11.12/11.16 -> 11.52/11.25 s, 8t 1.87/1.69 -> 1.84/1.74 s; first 30 s of uni48
  (128 ch f32 48 kHz) 382,752,728 B 51.914 % -> 365,524,214 B 49.577 % (-2.34 pt, 58 partner entries), decode 1t 7.99/8.08 ->
  8.76/8.52 s, 8t ~1.7 -> ~1.7-2.0 s. All bit-exact, MD5 OK.

Decoders may decode solved entries out of table order as long as every entry's inputs are decoded first (the reference decoder runs
dependency waves in parallel: a partner entry waits for its partner, a side 0/1 entry for every entry before it).

### 9.5 Ultra preset (encoder, not normative)
`--level ultra` / `-p ultra` / Level::Ultra / FFI level 3. Integer files with >= 64 channels (ULTRA_MIN_CH) use one plan (no plan search):
~170.7 ms frames x 6 (~1 s segments, so decode stays parallel and skippable), LMS cascades of at most 512 taps (PRESETS7 1-7, 9, 12, 13),
JX as max, and partner entries with a second partner (9.4) when least squares on (p, q) beats p alone by >= 0.05 bit/sample on the probes
(UPA_PARTNER2 overrides; the pre-screen reuses the O(N^2) Gram terms of 9.4, a small cost next to coding). Files with 16-63 channels (ULTRA_COMPACT_MIN_CH = 16) run 2 bounded-RAM plans (the 1 s ultra plan <= 512 taps and a 10 s-segment
full-preset plan, both with two-partner search; no whole-file 4 GB plans) and keep the smallest. Files with 3-15 channels run the
ultra plan next to the max plans (which keep single partners) and keep the smallest file, so size <= max; mono and stereo use the
max plans. Multichannel float32 follows the same channel-count rules (>= 64 / 16-63 / 3-15). Since the v2.4 refinement, multichannel float32 (float32, > 2 ch) no longer tries the five R9 long-segment
plans among the competing max plans (SPEC 8.6; `UPA_LONGSEG_FLOAT=1` restores them); on 7.2.4 #100 this leaves output byte-identical. Long-segment batching (seg >= 200k samples)
caps batch depth to 2*threads and 256 MB so 16/32-ch encodes stay under ~620 MB RSS (down from 3.0-4.2 GB).
Measured 16/32-ch ultra scaling (2 bounded plans, 8t, bit-exact): int24 16ch 37.427 % (36.8 s, 487 MB, dec 4.34/1.06 s vs old 131.5 s / 2.97 GB);
int24 32ch 38.058 % (50.9 s, 619 MB, dec 9.74/2.02 s vs old 248.9 s / 4.23 GB / 3.45 s @8t); f32 16ch 43.351 % (18.9 s, 481 MB, dec 1.35/0.23 s);
f32 32ch 47.428 % (28.9 s, 493 MB, dec 4.35/1.07 s).
Measured (pair root on channels 0/1, 8 threads, MD5 OK):
* leadme128_60s (128 ch int24 48 kHz): max 452,395,351 B 40.907 % (2977 s, 9.70 GB) -> ultra 446,066,055 B 40.334 % (-0.57 pt; 79.6 s, 266 MB);
  interleaved decode 1t 68.92/67.09 -> 31.89/32.55 s, 8t 16.13/16.50 -> 4.95/4.61 s.
* first 64 channels: max 37.932 % (760.9 s, 5.43 GB) -> ultra 36.847 % (-1.08 pt; 35.5 s, 180 MB).
* single-plan ultra vs max at 32 / 16 channels: 38.326 vs 38.053 %, 37.688 vs 37.427 % (max smaller, hence the 64-channel cutoff);
  6-ch t095 / t097 / t091: 41.877 vs 41.854 %, 36.990 vs 36.877 %, 44.454 vs 43.649 %. With the cutoff these files equal max.
* single-plan encode time 16 / 32 / 64 / 128 ch: 9.9 / 18.7 / 35.5 / 87.4 s (roughly linear; max 123.7 / 235.7 / 760.9 / 2977 s).
Float32 (float partners on; MD5 OK):
* first 30 s of uni48 (128 ch f32 48 kHz, int24 downmix root): max 357,865,136 B 48.539 % (372.7 s, 7.75 GB) -> ultra (single plan)
  353,011,122 B 47.880 % (-0.66 pt; 41.4 s, 273 MB); decode 1t 27.12/26.83 -> 16.31/16.19 s, 8t 5.82/5.57 -> 2.62/2.51 s.
* full-length uni48 (128 ch f32 48 kHz, 212.55 s, 5,223,715,840 B PCM): default 2,725,135,545 B 52.169 % (encode 174.8 s @8t, 275 MB;
  decode 60.93 s @1t / 15.52 s @8t; earlier default without float partners 54.512 %); ultra 2,644,118,019 B 50.618 % (encode 296.7 s @8t,
  276 MB; decode 119.40 s @1t / 16.22 s @8t; WavPack -hhx3 55.539 %, -4.92 pt). Bit-exact, MD5 OK.
* #100 (13 ch f32 192 kHz, 3-63 channels, competing path): max 424,373,007 B 47.228 % (1199.8 s under UPA_MEM_MB=6000, 8.23 GB; the
  unbudgeted run was OOM-killed at 12.7 GB on the 15 GB box) and ultra 424,373,007 B (725.1 s, 11.5 GB), byte-identical files; both
  429,372,383 B 47.785 % before float partners (-0.56 pt). Decode 1t ~35.2-35.8 s, 8t ~5.1-5.5 s for both.

### 9.6 ADM BWF metadata and per-channel descriptor table
Inside the existing static spatial JSON blob (profile 0x04 / 0x05; decoders ignore unknown keys, so older 2.x decoders still decode the audio):
* `"upa_channels"`: optional array of `{"channel": u16, "id": str, "name": str, "role": str, "group": str}` descriptors
  (role: bed, object, stem, hoa, matrix, binaural, ...; group: slash-delimited hierarchy such as `Orchestra/Strings`).
  Every group-path prefix and every non-empty role is also written as a header preset, so `--channels <group>` / `--group <group>` selects those
  branches without parsing JSON; `--channels name:<name>` or a bare channel name resolves through `upa_channels`. Root and partner dependencies
  of the requested channels are decoded automatically (as for any selective decode).
* `"upa_adm"`: optional object with the base64 raw bytes of the `bext`, `chna` and `axml` chunks (`bext_b64`, `chna_b64`, `axml_b64`).
  The encoder reads them from RIFF / RF64 / BW64 input (chunks before or after `data`), fills `upa_channels` and the group presets from the
  ITU-R BS.2076 / BS.2088 `chna` + `axml` (audioContent / audioObject / audioChannelFormat names and typeDefinition), and stores the raw chunks.
  A full-channel WAV decode writes `bext` before `fmt ` and `chna` / `axml` after `data`, byte-identical to the input chunks (RIFF below 4 GiB,
  BW64 with ds64 above). CLI: `upa encode --channel ch:name[:role[:group]]` adds or overrides descriptors; `upa info` lists them.
* ADM position/gain keyframes: when an ADM `axml` chunk contains `audioChannelFormat` elements with two or more
  `audioBlockFormat` blocks carrying `<position>` (spherical `azimuth`/`elevation`/`distance` or Cartesian `X`/`Y`/`Z`)
  and optional `<gain>` (linear or `dB`) at `rtime` timecodes (decimal or fractional `S` notation), and the spatial JSON
  does not already define `"objects"`, the encoder resamples those trajectories onto a uniform metadata frame rate
  (10 / 20 / 50 Hz) and stores them as Level 3 `objects` series (`azimuth_deg`, `elevation_deg`, `distance`, `gain_linear`)
  so time-varying object pan prediction and spatial-branch extraction work out of the box.
* `"upa_manifest"`: optional array of `{"file": str, "channels": [u16, ...], "frames": u64, "role": str, "group": str}`
  entries recording multi-file stem folders and derived renders packed into one `.upa` archive.
  CLI: `upa encode --manifest <manifest.json> <out.upa>` and/or `--render <name>:<wav>` assembles stems (zero-padding
  shorter stems to the longest) and derived renders (under `Renders/<name>` group presets) into one archive;
  `upa decode <in.upa> --manifest-out <dir>` extracts every stem and render back to its individual WAV at its exact
  original frame count (rejecting absolute or `..` paths); `upa info` summarizes manifest entries.
