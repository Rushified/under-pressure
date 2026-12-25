/*
 * Under Pressure SDK - C API (libunderpressure_sdk), v2.4.0.  Apache-2.0.
 *
 *   #include <underpressure_sdk.h>      link: -lunderpressure_sdk -lpthread -ldl -lm   (or pkg-config / CMake target)
 *
 * 1. Everything in underpressure.h (v0.1 path-based encode / decode-to-WAV ABI) is re-exported.
 * 2. UpaStream: random-access streaming reader over a path or caller I/O (FFmpeg AVIOContext, VLC stream_t,
 *    HTTP Range client, memory).  Decodes ONE 1-second segment at a time and reads ONLY that segment's bytes of the
 *    selected branches (Level 1 stereo root / Level 2 channels).  Seeking = picking a segment + a sample offset.
 *    Every segment is checksum-verified by libunderpressure.  One UpaStream per thread.
 *    (This is the native implementation of the proposed underpressure_ext.h reader API, without the temp-WAV shim.)
 * 3. Level 3 spatial JSON, rebuilt byte-for-byte from the spatial leaves (a few KB read).
 * 4. Header-only real-time helpers: a wait-free SPSC float ring (C11 atomics) for audio engines, and a segment cursor.
 */
#ifndef UNDERPRESSURE_SDK_H
#define UNDERPRESSURE_SDK_H
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "underpressure.h"
#ifdef __cplusplus
#include <atomic>
#define UPA_ATOMIC(T) std::atomic<T>
#define UPA_LOAD_ACQ(p) (p).load(std::memory_order_acquire)
#define UPA_LOAD_RLX(p) (p).load(std::memory_order_relaxed)
#define UPA_STORE_REL(p, v) (p).store((v), std::memory_order_release)
extern "C" {
#else
#include <stdatomic.h>
#define UPA_ATOMIC(T) _Atomic(T)
#define UPA_LOAD_ACQ(p) atomic_load_explicit(&(p), memory_order_acquire)
#define UPA_LOAD_RLX(p) atomic_load_explicit(&(p), memory_order_relaxed)
#define UPA_STORE_REL(p, v) atomic_store_explicit(&(p), (v), memory_order_release)
#endif

#define UPA_SDK_VERSION "2.4.0"
#define UPA_SEL_ROOT (-1) /* channel selector for the Level 1 stereo root (2 output channels: L, R) */

const char *upa_sdk_version(void);

/* ---------------- streaming reader ---------------- */
typedef struct UpaStream UpaStream;

/* Same layout as UpaIO in underpressure_ext.h.  read_at must read exactly len bytes at absolute offset off, return 0 on
 * success.  If read_at is NULL, path is opened instead. */
typedef struct UpaStreamIO {
    void *opaque;
    uint64_t size;
    int32_t (*read_at)(void *opaque, uint64_t off, void *buf, size_t len);
    const char *path;
} UpaStreamIO;

typedef struct UpaStreamInfo {
    uint32_t sample_rate, channels, format /* UPA_FORMAT_INT24 / UPA_FORMAT_FLOAT32 */, bits_per_sample;
    uint64_t total_samples;
    uint32_t segments, segment_samples, frame_size, branches;
    uint64_t file_size, header_index_bytes;
    int32_t has_spatial;
    int32_t root_a, root_b; /* master pair used as the Level 1 root, or -1/-1 for a stereo downmix root */
} UpaStreamInfo;

const char *upa_stream_last_error(void); /* thread-local */
UpaStream *upa_stream_open(const char *path);
UpaStream *upa_stream_open_io(const UpaStreamIO *io); /* io is copied; opaque must outlive the stream */
void upa_stream_close(UpaStream *s);
int32_t upa_stream_info(const UpaStream *s, UpaStreamInfo *out);
/* kind: 0 = Level 1 root, 1 = Level 2 channel, 2 = Level 3 spatial leaf; channel = -1 for the root.  Any out pointer may be NULL. */
int32_t upa_stream_branch(const UpaStream *s, uint32_t i, uint32_t *kind, uint32_t *level, int32_t *channel, uint64_t *bytes, char *name_buf, size_t name_cap);
void upa_stream_set_threads(UpaStream *s, uint32_t n); /* codec worker threads per segment (default / 0 = all cores) */
uint64_t upa_stream_bytes_read(const UpaStream *s);   /* bytes fetched through I/O so far */
/* channels[i] = UPA_SEL_ROOT or a master channel index.  Returns the number of output channels (0 on error). */
uint32_t upa_stream_output_channels(const UpaStream *s, const int32_t *channels, uint32_t n);
/* The coalesced [start, end) byte ranges segment seg needs for this selection -> plan HTTP Range requests.
 * ranges receives up to cap_pairs (start, end) pairs; *n_pairs receives the total. */
int32_t upa_stream_segment_ranges(const UpaStream *s, uint32_t seg, const int32_t *channels, uint32_t n, uint64_t *ranges, uint32_t cap_pairs, uint32_t *n_pairs);
/* Decode one segment, interleaved, packed little-endian exactly like a WAV data chunk (3 B int24 / 4 B float32). out_cap in bytes. */
int32_t upa_stream_decode_segment(UpaStream *s, uint32_t seg, const int32_t *channels, uint32_t n, uint8_t *out, size_t out_cap, uint64_t *out_samples);
/* Same, as interleaved float32 (int24 * 2^-23, exact).  out_cap in floats. */
int32_t upa_stream_decode_segment_f32(UpaStream *s, uint32_t seg, const int32_t *channels, uint32_t n, float *out, size_t out_cap, uint64_t *out_samples);
/* Tree-level stepped start (v1.2.1): decode the Level 1 root of seg into root_scratch (interleaved L/R float32, root_cap
 * floats >= 2 * segment_samples), call on_root(user, root, samples) so playback can start at once, then decode the full
 * selection into out (Level 2 chains in parallel, predicted from the cached root, which is not read or decoded again).
 * out is bit-identical to upa_stream_decode_segment_f32.  Calling the ROOT selection and then the full selection of the
 * same segment back-to-back gets the same root reuse.  on_root may be NULL. */
int32_t upa_stream_decode_segment_root_first_f32(UpaStream *s, uint32_t seg, const int32_t *channels, uint32_t n,
    float *root_scratch, size_t root_cap, void (*on_root)(void *user, const float *root_lr, uint64_t samples), void *user,
    float *out, size_t out_cap, uint64_t *out_samples);
/* Level 3 spatial JSON (byte-identical to the encoder's input) or NULL if none. Owned by s, valid until upa_stream_close. */
const char *upa_stream_spatial_json(UpaStream *s, size_t *len);

/* ---------------- helpers: segment cursor (non-real-time thread) ---------------- */
typedef struct UpaSegmentCursor {
    UpaStream *s; int32_t sel[64]; uint32_t nsel, nout, next_seg, segments; uint64_t samples;
    float *buf; size_t cap; /* interleaved float32, segment_samples * nout */
} UpaSegmentCursor;
static inline int upa_cursor_init(UpaSegmentCursor *c, UpaStream *s, const int32_t *channels, uint32_t n) {
    UpaStreamInfo i; memset(c, 0, sizeof *c);
    if (n == 0 || n > 64 || upa_stream_info(s, &i)) return -1;
    c->s = s; memcpy(c->sel, channels, n * sizeof(int32_t)); c->nsel = n; c->segments = i.segments;
    c->nout = upa_stream_output_channels(s, channels, n); if (!c->nout) return -1;
    c->cap = (size_t)i.segment_samples * c->nout; c->buf = (float *)malloc(c->cap * sizeof(float));
    return c->buf ? 0 : -1;
}
/* Decodes the next segment into c->buf (c->samples frames).  Returns 1 = got a segment, 0 = end, -1 = error. */
static inline int upa_cursor_next(UpaSegmentCursor *c) {
    if (c->next_seg >= c->segments) return 0;
    if (upa_stream_decode_segment_f32(c->s, c->next_seg, c->sel, c->nsel, c->buf, c->cap, &c->samples)) return -1;
    c->next_seg++; return 1;
}
static inline void upa_cursor_seek_segment(UpaSegmentCursor *c, uint32_t seg) { c->next_seg = seg; }
static inline void upa_cursor_free(UpaSegmentCursor *c) { free(c->buf); c->buf = NULL; }

/* ---------------- helpers: wait-free SPSC float ring for audio threads ----------------
 * One producer thread (decoder) and one consumer thread (audio callback).  Indices are monotonically increasing
 * 64-bit counters; capacity must be a power of two.  No locks, no allocation, no syscalls in push/pop. */
typedef struct UpaRtRing {
    float *buf; uint64_t mask;
    UPA_ATOMIC(uint64_t) head; /* written by producer */
    UPA_ATOMIC(uint64_t) tail; /* written by consumer */
} UpaRtRing;
/* storage must hold capacity_pow2 floats and outlive the ring. */
static inline int upa_rt_ring_init(UpaRtRing *r, float *storage, uint64_t capacity_pow2) {
    if (!storage || capacity_pow2 < 2 || (capacity_pow2 & (capacity_pow2 - 1))) return -1;
    r->buf = storage; r->mask = capacity_pow2 - 1; UPA_STORE_REL(r->head, 0); UPA_STORE_REL(r->tail, 0); return 0;
}
static inline uint64_t upa_rt_ring_available(UpaRtRing *r) { return UPA_LOAD_ACQ(r->head) - UPA_LOAD_ACQ(r->tail); }
static inline uint64_t upa_rt_ring_free(UpaRtRing *r) { return r->mask + 1 - upa_rt_ring_available(r); }
static inline uint64_t upa_rt_ring_write_index(UpaRtRing *r) { return UPA_LOAD_ACQ(r->head); }
/* producer */
static inline size_t upa_rt_ring_push(UpaRtRing *r, const float *src, size_t n) {
    uint64_t h = UPA_LOAD_RLX(r->head), t = UPA_LOAD_ACQ(r->tail), room = r->mask + 1 - (h - t);
    if (n > room) n = (size_t)room;
    for (size_t i = 0; i < n; i++) r->buf[(h + i) & r->mask] = src[i];
    UPA_STORE_REL(r->head, h + n); return n;
}
/* consumer */
static inline size_t upa_rt_ring_pop(UpaRtRing *r, float *dst, size_t n) {
    uint64_t t = UPA_LOAD_RLX(r->tail), h = UPA_LOAD_ACQ(r->head);
    if (n > h - t) n = (size_t)(h - t);
    for (size_t i = 0; i < n; i++) dst[i] = r->buf[(t + i) & r->mask];
    UPA_STORE_REL(r->tail, t + n); return n;
}
/* consumer: drop everything written before absolute write index idx (used for flush-on-seek). */
static inline void upa_rt_ring_skip_to(UpaRtRing *r, uint64_t idx) {
    uint64_t t = UPA_LOAD_RLX(r->tail), h = UPA_LOAD_ACQ(r->head);
    if (idx > h) idx = h;
    if (idx > t) UPA_STORE_REL(r->tail, idx);
}

#ifdef __cplusplus
}
#endif
#endif /* UNDERPRESSURE_SDK_H */
