/* upa_daw_engine.c - see upa_daw_engine.h.  Apache-2.0. */
#define _POSIX_C_SOURCE 200809L
#include "upa_daw_engine.h"
#include <underpressure_sdk.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef struct Track { int32_t channel; char name[64]; uint32_t n; float *az, *el, *dist, *gain; } Track;

struct UpaDawEngine {
    UpaStream *s; UpaStreamInfo info; uint32_t stride, n_all; int32_t sel_all[UPA_DAW_MAX_OUT];
    float *ring_mem, *dec, *stage, *scratch, *rootbuf; _Atomic int stepped; _Atomic uint64_t first_ns, promote_ns, promotions, full_est_ns; size_t dec_cap; uint32_t max_frames; UpaRtRing ring;
    pthread_t th; int th_started; char path[1024]; char err[256];
    /* audio thread -> reader */
    _Atomic uint64_t req_gen, req_pos; _Atomic int req_mode, stop;
    /* reader -> audio thread */
    _Atomic uint64_t ack_gen, flush_at, ack_ns; _Atomic int eof;
    _Atomic uint64_t segs, bytes_read, max_dec_ns;
    /* audio-thread state */
    uint64_t local_gen, play_pos, seek_pos, skip_frames, req_ns; int need_flush, mode;
    float gain_cur; _Atomic float gain_tgt;
    _Atomic uint64_t underruns, seeks, pending_blocks; _Atomic uint64_t last_seek_ns;
    /* Level 3 */
    int nobj; double md_rate; Track obj[UPA_DAW_MAX_OBJECTS];
};

static uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }
static void nap_ms(long ms) { struct timespec t = { 0, ms * 1000000L }; nanosleep(&t, NULL); }
static uint64_t pow2_at_least(uint64_t v) { uint64_t p = 2; while (p < v) p <<= 1; return p; }

/* ---------- Level 3: parse the spatial JSON (non-RT) ---------- */
static uint32_t parse_series(const char *obj, const char *end, const char *key, float **out) {
    char pat[64]; snprintf(pat, sizeof pat, "\"%s\":[", key);
    const char *p = strstr(obj, pat); *out = NULL; if (!p || p >= end) return 0; p += strlen(pat);
    uint32_t n = 0, cap = 256; float *v = malloc(cap * sizeof *v); if (!v) return 0;
    while (*p && *p != ']') { char *e; double x = strtod(p, &e); if (e == p) break;
        if (n == cap) { float *nv = realloc(v, (cap *= 2) * sizeof *v); if (!nv) break; v = nv; }
        v[n++] = (float)x; p = e; if (*p == ',') p++; }
    *out = v; return n;
}
static void parse_spatial(UpaDawEngine *e, const char *j, size_t len) {
    const char *r = strstr(j, "\"metadata_frame_rate_hz\":"); e->md_rate = r ? atof(r + 25) : 0;
    const char *o = strstr(j, "\"objects\":["); if (!o) return;
    for (const char *p = strstr(o, "{\"channel\":"); p && e->nobj < UPA_DAW_MAX_OBJECTS; p = strstr(p + 1, "{\"channel\":")) {
        const char *nx = strstr(p + 1, "{\"channel\":"), *end = nx ? nx : j + len; Track *t = &e->obj[e->nobj++];
        t->channel = atoi(p + 11);
        const char *nm = strstr(p, "\"name\":\""); if (nm && nm < end) { nm += 8; size_t k = 0; while (nm[k] && nm[k] != '"' && k < 63) { t->name[k] = nm[k]; k++; } t->name[k] = 0; }
        uint32_t a = parse_series(p, end, "azimuth_deg", &t->az), b = parse_series(p, end, "elevation_deg", &t->el);
        uint32_t c = parse_series(p, end, "distance_m", &t->dist), d = parse_series(p, end, "gain_linear", &t->gain);
        t->n = a; if (b && b < t->n) t->n = b; if (c && c < t->n) t->n = c; if (d && d < t->n) t->n = d;
    }
}

/* ---------- reader thread ---------- */
static void *reader_main(void *arg) {
    UpaDawEngine *e = arg; uint64_t gen = 0, pos = 0; int mode = 0; size_t off = 0, len = 0;
    int step = 0, first_done = 1; uint32_t xseg = 0, xoff = 0; uint64_t t_req = 0; /* step: 0 off, 1 root phase, 2 promote */
    const uint32_t xf = (uint32_t)((uint64_t)e->info.sample_rate * UPA_DAW_XFADE_MS / 1000) | 1u;
    const uint32_t segsz = e->info.segment_samples, S = e->stride; const int32_t root[1] = { UPA_SEL_ROOT };
    while (!atomic_load_explicit(&e->stop, memory_order_acquire)) {
        uint64_t g = atomic_load_explicit(&e->req_gen, memory_order_acquire);
        if (g != gen) {
            gen = g; pos = atomic_load_explicit(&e->req_pos, memory_order_acquire); mode = atomic_load_explicit(&e->req_mode, memory_order_acquire);
            off = len = 0; atomic_store_explicit(&e->eof, 0, memory_order_release);
            atomic_store_explicit(&e->flush_at, upa_rt_ring_write_index(&e->ring), memory_order_release);
            t_req = now_ns(); first_done = 0;
            step = (mode == UPA_MON_ALL && e->n_all > 2 && atomic_load_explicit(&e->stepped, memory_order_relaxed)) ? 1 : 0;
            atomic_store_explicit(&e->ack_ns, t_req, memory_order_release);
            atomic_store_explicit(&e->ack_gen, g, memory_order_release);
        }
        if (off == len && step && pos < e->info.total_samples) {
            if (step == 1) {   /* Level 1 root of the target segment first -> instant audio */
                uint32_t seg = (uint32_t)(pos / segsz), inner = (uint32_t)(pos % segsz); uint64_t got = 0, t0 = now_ns();
                if (upa_stream_decode_segment_f32(e->s, seg, root, 1, e->rootbuf, (size_t)segsz * 2, &got) || got <= inner) { step = 0; continue; }
                uint64_t rdt = now_ns() - t0, est = atomic_load(&e->full_est_ns); if (est < 3 * rdt / 2) est = 3 * rdt / 2;
                uint64_t want = (3 * est / 2 + 20000000ull) * e->info.sample_rate / 1000000000ull, rem = got - inner;
                uint64_t P = want < rem ? want : rem;
                for (uint64_t t = 0; t < P; t++) for (uint32_t c = 0; c < S; c++) e->stage[t * S + c] = c < 2 ? e->rootbuf[(inner + t) * 2 + c] : 0.0f;
                len = (size_t)P * S; off = 0; pos = (uint64_t)seg * segsz + inner + P;
                if (P < rem) { step = 2; xseg = seg; xoff = (uint32_t)(inner + P); }
                else if (pos >= e->info.total_samples) step = 0;   /* root phase continues into the next segment */
                atomic_fetch_add(&e->segs, 1); atomic_store(&e->bytes_read, upa_stream_bytes_read(e->s));
            } else {           /* full Level 2 bed (parallel, reuses the cached root) + equal-power crossfade */
                uint64_t got = 0, t0 = now_ns(); const uint32_t nout = e->n_all;
                if (upa_stream_decode_segment_f32(e->s, xseg, e->sel_all, e->n_all, e->dec, e->dec_cap, &got)) {
                    snprintf(e->err, sizeof e->err, "segment %u: %s", xseg, upa_stream_last_error()); atomic_store_explicit(&e->eof, 1, memory_order_release); step = 0; nap_ms(5); continue; }
                uint64_t dt = now_ns() - t0; atomic_store(&e->full_est_ns, dt); if (dt > atomic_load(&e->max_dec_ns)) atomic_store(&e->max_dec_ns, dt);
                for (uint64_t t = xoff; t < got; t++) { uint64_t k = t - xoff;
                    float gi = 1.0f, go = 0.0f; if (k < xf) { float x = ((float)k + 0.5f) / (float)xf; gi = sinf(x * 1.57079632679f); go = cosf(x * 1.57079632679f); }
                    for (uint32_t c = 0; c < S; c++) { float v = c < nout ? e->dec[t * nout + c] : 0.0f;
                        if (k < xf) v = v * gi + (c < 2 ? e->rootbuf[t * 2 + c] : 0.0f) * go;
                        e->stage[k * S + c] = v; } }
                len = (size_t)(got - xoff) * S; off = 0; pos = (uint64_t)xseg * segsz + got; step = 0;
                atomic_fetch_add(&e->segs, 1); atomic_store(&e->bytes_read, upa_stream_bytes_read(e->s));
                atomic_fetch_add(&e->promotions, 1); atomic_store(&e->promote_ns, now_ns() - t_req);
            }
            if (!first_done) { first_done = 1; atomic_store(&e->first_ns, now_ns() - t_req); }
            continue;
        }
        if (off == len) {
            if (pos >= e->info.total_samples) { atomic_store_explicit(&e->eof, 1, memory_order_release); nap_ms(2); continue; }
            uint32_t seg = (uint32_t)(pos / segsz), inner = (uint32_t)(pos % segsz); uint64_t got = 0;
            uint32_t nout = mode == UPA_MON_ALL ? e->n_all : 2; uint64_t t0 = now_ns();
            if (upa_stream_decode_segment_f32(e->s, seg, mode == UPA_MON_ALL ? e->sel_all : root, mode == UPA_MON_ALL ? e->n_all : 1, e->dec, e->dec_cap, &got)) {
                snprintf(e->err, sizeof e->err, "segment %u: %s", seg, upa_stream_last_error()); atomic_store_explicit(&e->eof, 1, memory_order_release); nap_ms(5); continue; }
            uint64_t dt = now_ns() - t0; if (dt > atomic_load(&e->max_dec_ns)) atomic_store(&e->max_dec_ns, dt);
            atomic_fetch_add(&e->segs, 1); atomic_store(&e->bytes_read, upa_stream_bytes_read(e->s));
            for (uint64_t t = inner; t < got; t++) for (uint32_t c = 0; c < S; c++)
                e->stage[(t - inner) * S + c] = c < nout ? e->dec[t * nout + c] : 0.0f;
            len = (size_t)(got - inner) * S; off = 0; pos = (uint64_t)seg * segsz + got;
            if (!first_done) { first_done = 1; atomic_store(&e->first_ns, now_ns() - t_req); }
            /* A seek that lands near the end of a segment leaves only a short tail; decode the next segment too before
               publishing, so the following decode never races playback (heavier v1.1 LMS segments take ~50-90 ms). */
            if (got - inner < segsz / 4 && got == segsz && pos < e->info.total_samples) {
                uint64_t got2 = 0; t0 = now_ns();
                if (upa_stream_decode_segment_f32(e->s, seg + 1, mode == UPA_MON_ALL ? e->sel_all : root, mode == UPA_MON_ALL ? e->n_all : 1, e->dec, e->dec_cap, &got2) == 0) {
                    dt = now_ns() - t0; if (dt > atomic_load(&e->max_dec_ns)) atomic_store(&e->max_dec_ns, dt);
                    atomic_fetch_add(&e->segs, 1); atomic_store(&e->bytes_read, upa_stream_bytes_read(e->s));
                    float *st = e->stage + len;
                    for (uint64_t t = 0; t < got2; t++) for (uint32_t c = 0; c < S; c++) st[t * S + c] = c < nout ? e->dec[t * nout + c] : 0.0f;
                    len += (size_t)got2 * S; pos += got2;
                }
            }
            continue;
        }
        uint64_t fr = upa_rt_ring_free(&e->ring); fr -= fr % S;
        size_t want = len - off; if (want > fr) want = (size_t)fr;
        size_t n = want ? upa_rt_ring_push(&e->ring, e->stage + off, want) : 0; off += n;
        if (n == 0) nap_ms(1);
    }
    return NULL;
}

/* ---------- main thread API ---------- */
UpaDawEngine *upa_daw_create(void) {
    UpaDawEngine *e = calloc(1, sizeof *e); if (!e) return NULL;
    e->gain_cur = 1.0f; atomic_store(&e->gain_tgt, 1.0f); atomic_store(&e->stepped, 1); return e;
}
const char *upa_daw_last_error(const UpaDawEngine *e) { return e->err; }
int upa_daw_loaded(const UpaDawEngine *e) { return e->s != NULL; }
const char *upa_daw_path(const UpaDawEngine *e) { return e->path; }
uint32_t upa_daw_sample_rate(const UpaDawEngine *e) { return e->info.sample_rate; }
uint32_t upa_daw_file_channels(const UpaDawEngine *e) { return e->info.channels; }
uint32_t upa_daw_bed_channels(const UpaDawEngine *e) { return e->stride; }
uint64_t upa_daw_total_samples(const UpaDawEngine *e) { return e->info.total_samples; }
uint32_t upa_daw_segment_samples(const UpaDawEngine *e) { return e->info.segment_samples; }
int upa_daw_object_count(const UpaDawEngine *e) { return e->nobj; }
const char *upa_daw_object_name(const UpaDawEngine *e, int i) { return i >= 0 && i < e->nobj ? e->obj[i].name : ""; }

static void request(UpaDawEngine *e, uint64_t pos, int mode) {
    e->seek_pos = e->play_pos = pos; e->mode = mode; e->local_gen++; e->need_flush = 1; e->skip_frames = 0; e->req_ns = now_ns(); /* vDSO clock read, no syscall on Linux/macOS */
    atomic_store_explicit(&e->req_pos, pos, memory_order_release);
    atomic_store_explicit(&e->req_mode, mode, memory_order_release);
    atomic_store_explicit(&e->req_gen, e->local_gen, memory_order_release);
    atomic_fetch_add_explicit(&e->seeks, 1, memory_order_relaxed);
}

void upa_daw_unload(UpaDawEngine *e) {
    if (e->th_started) { atomic_store(&e->stop, 1); pthread_join(e->th, NULL); e->th_started = 0; }
    if (e->s) upa_stream_close(e->s);
    free(e->ring_mem); free(e->dec); free(e->stage); free(e->rootbuf);
    for (int i = 0; i < e->nobj; i++) { free(e->obj[i].az); free(e->obj[i].el); free(e->obj[i].dist); free(e->obj[i].gain); }
    float *scratch = e->scratch; uint32_t mf = e->max_frames; float g = e->gain_cur; int st = atomic_load(&e->stepped);
    UpaDawEngine z; memset(&z, 0, sizeof z); *e = z; e->scratch = scratch; e->max_frames = mf; e->gain_cur = g; atomic_store(&e->gain_tgt, g); atomic_store(&e->stepped, st);
}
void upa_daw_destroy(UpaDawEngine *e) { if (!e) return; upa_daw_unload(e); free(e->scratch); free(e); }

int upa_daw_prepare(UpaDawEngine *e, uint32_t max_frames) {
    if (max_frames <= e->max_frames && e->scratch) return 0;
    float *s = malloc(sizeof(float) * max_frames * UPA_DAW_MAX_OUT); if (!s) return -1;
    free(e->scratch); e->scratch = s; e->max_frames = max_frames; return 0;
}

int upa_daw_load(UpaDawEngine *e, const char *path, UpaMonitorMode mode) {
    upa_daw_unload(e);
    UpaStream *s = upa_stream_open(path);
    if (!s) { snprintf(e->err, sizeof e->err, "%s", upa_stream_last_error()); return -1; }
    e->s = s; upa_stream_info(s, &e->info); upa_stream_set_threads(s, 0); /* all cores: Level 2 chains of a segment decode in parallel */
    snprintf(e->path, sizeof e->path, "%s", path);
    e->n_all = e->info.channels < UPA_DAW_MAX_OUT ? e->info.channels : UPA_DAW_MAX_OUT;
    for (uint32_t c = 0; c < e->n_all; c++) e->sel_all[c] = (int32_t)c;
    e->stride = e->n_all < 2 ? 2 : e->n_all;
    uint64_t seg = e->info.segment_samples, cap = pow2_at_least(seg * e->stride);
    e->dec_cap = (size_t)seg * (e->stride > 2 ? e->stride : 2);
    e->dec = malloc(e->dec_cap * sizeof(float)); e->stage = malloc(2 * seg * e->stride * sizeof(float)); /* up to 2 segments after a late seek */ e->ring_mem = malloc(cap * sizeof(float));
    e->rootbuf = malloc((size_t)seg * 2 * sizeof(float));
    if (!e->rootbuf || !e->dec || !e->stage || !e->ring_mem || upa_rt_ring_init(&e->ring, e->ring_mem, cap)) { snprintf(e->err, sizeof e->err, "out of memory"); upa_daw_unload(e); return -1; }
    size_t jl = 0; const char *j = e->info.has_spatial ? upa_stream_spatial_json(s, &jl) : NULL;
    if (j) parse_spatial(e, j, jl);
    request(e, 0, mode);
    if (pthread_create(&e->th, NULL, reader_main, e)) { snprintf(e->err, sizeof e->err, "pthread_create failed"); upa_daw_unload(e); return -1; }
    e->th_started = 1; return 0;
}

int upa_daw_wait_ready(UpaDawEngine *e, uint32_t min_frames, uint32_t timeout_ms) {
    if (!e->s) return -1;
    for (uint32_t t = 0; t <= timeout_ms; t++) {
        if (atomic_load(&e->ack_gen) == e->local_gen) {
            uint64_t avail = (upa_rt_ring_write_index(&e->ring) - atomic_load(&e->flush_at)) / e->stride;
            if (avail >= min_frames || atomic_load(&e->eof)) return 0;
        }
        nap_ms(1);
    }
    return -1;
}

void upa_daw_stats(const UpaDawEngine *e, UpaDawStats *o) {
    o->underruns = atomic_load(&((UpaDawEngine *)e)->underruns); o->seeks = atomic_load(&((UpaDawEngine *)e)->seeks);
    o->segments_decoded = atomic_load(&((UpaDawEngine *)e)->segs); o->bytes_read = atomic_load(&((UpaDawEngine *)e)->bytes_read);
    o->pending_seek_blocks = atomic_load(&((UpaDawEngine *)e)->pending_blocks);
    o->max_segment_decode_ms = atomic_load(&((UpaDawEngine *)e)->max_dec_ns) / 1e6;
    o->last_seek_service_ms = atomic_load(&((UpaDawEngine *)e)->last_seek_ns) / 1e6;
    o->last_first_audio_ms = atomic_load(&((UpaDawEngine *)e)->first_ns) / 1e6;
    o->last_promote_ms = atomic_load(&((UpaDawEngine *)e)->promote_ns) / 1e6;
    o->promotions = atomic_load(&((UpaDawEngine *)e)->promotions);
}

/* ---------- audio thread ---------- */
void upa_daw_seek(UpaDawEngine *e, uint64_t sample) { if (e->s) request(e, sample, e->mode); }
void upa_daw_set_mode(UpaDawEngine *e, UpaMonitorMode m) { if (e->s && (int)m != e->mode) request(e, e->play_pos, (int)m); else e->mode = (int)m; }
void upa_daw_set_stepped_start(UpaDawEngine *e, int on) { atomic_store_explicit(&e->stepped, on ? 1 : 0, memory_order_relaxed); }
int upa_daw_stepped_start(const UpaDawEngine *e) { return atomic_load_explicit(&((UpaDawEngine *)e)->stepped, memory_order_relaxed); }
UpaMonitorMode upa_daw_mode(const UpaDawEngine *e) { return (UpaMonitorMode)e->mode; }
void upa_daw_set_gain_db(UpaDawEngine *e, float db) { atomic_store_explicit(&e->gain_tgt, db <= -120.0f ? 0.0f : powf(10.0f, db / 20.0f), memory_order_relaxed); }
uint64_t upa_daw_position(const UpaDawEngine *e) { return e->play_pos; }
int upa_daw_seek_pending(const UpaDawEngine *e) { return e->s && (atomic_load_explicit(&((UpaDawEngine *)e)->ack_gen, memory_order_acquire) != e->local_gen || e->skip_frames > 0); }
void upa_daw_sync_transport(UpaDawEngine *e, int playing, uint64_t host_sample) {
    if (!e->s || !playing) return;
    uint64_t d = host_sample > e->play_pos ? host_sample - e->play_pos : e->play_pos - host_sample;
    if (d > 1) request(e, host_sample, e->mode);
}

static void zero(float *const *out, uint32_t nch, uint32_t from, uint32_t frames) {
    for (uint32_t c = 0; c < nch; c++) if (out[c]) memset(out[c] + from, 0, (frames - from) * sizeof(float));
}

uint32_t upa_daw_process(UpaDawEngine *e, float *const *out, uint32_t nch, uint32_t frames, int playing) {
    if (!e->s || !playing || !e->scratch || frames > e->max_frames) { zero(out, nch, 0, frames); return 0; }
    const uint32_t S = e->stride;
    if (atomic_load_explicit(&e->ack_gen, memory_order_acquire) != e->local_gen) {   /* seek in flight */
        zero(out, nch, 0, frames); e->play_pos += frames; atomic_fetch_add_explicit(&e->pending_blocks, 1, memory_order_relaxed); return 0; }
    if (e->need_flush) {
        upa_rt_ring_skip_to(&e->ring, atomic_load_explicit(&e->flush_at, memory_order_acquire));
        e->need_flush = 0; e->skip_frames = e->play_pos - e->seek_pos;  /* frames the host moved on while we sought */
        { uint64_t a = atomic_load_explicit(&e->ack_ns, memory_order_acquire); atomic_store_explicit(&e->last_seek_ns, a > e->req_ns ? a - e->req_ns : 0, memory_order_relaxed); }
    }
    while (e->skip_frames) {
        uint64_t avail = upa_rt_ring_available(&e->ring) / S, k = e->skip_frames < avail ? e->skip_frames : avail; if (!k) break;
        upa_rt_ring_skip_to(&e->ring, UPA_LOAD_RLX(e->ring.tail) + k * S); e->skip_frames -= k;
    }
    if (e->skip_frames) { zero(out, nch, 0, frames); e->play_pos += frames; e->skip_frames += frames; return 0; }
    uint64_t avail = upa_rt_ring_available(&e->ring) / S; uint32_t k = avail < frames ? (uint32_t)avail : frames;
    upa_rt_ring_pop(&e->ring, e->scratch, (size_t)k * S);
    float g0 = e->gain_cur, g1 = atomic_load_explicit(&e->gain_tgt, memory_order_relaxed);
    for (uint32_t c = 0; c < nch; c++) {
        float *o = out[c]; if (!o) continue;
        if (c >= S) { memset(o, 0, frames * sizeof(float)); continue; }
        if (g0 == g1) { if (g1 == 1.0f) for (uint32_t t = 0; t < k; t++) o[t] = e->scratch[(size_t)t * S + c];
                        else for (uint32_t t = 0; t < k; t++) o[t] = e->scratch[(size_t)t * S + c] * g1; }
        else { float d = (g1 - g0) / (float)frames; for (uint32_t t = 0; t < k; t++) o[t] = e->scratch[(size_t)t * S + c] * (g0 + d * (float)t); }
        if (k < frames) memset(o + k, 0, (frames - k) * sizeof(float));
    }
    e->gain_cur = g1;
    if (k < frames) {
        if (!atomic_load_explicit(&e->eof, memory_order_acquire)) { atomic_fetch_add_explicit(&e->underruns, 1, memory_order_relaxed); e->skip_frames += frames - k; }
    }
    e->play_pos += frames; return k;
}

int upa_daw_objects_at(const UpaDawEngine *e, double secs, UpaDawObject *out, int max) {
    int n = e->nobj < max ? e->nobj : max; size_t f = e->md_rate > 0 && secs > 0 ? (size_t)(secs * e->md_rate) : 0;
    for (int i = 0; i < n; i++) { const Track *t = &e->obj[i]; size_t k = t->n ? (f < t->n ? f : t->n - 1) : 0;
        out[i].channel = t->channel; out[i].azimuth_deg = t->az && t->n ? t->az[k] : 0; out[i].elevation_deg = t->el && t->n ? t->el[k] : 0;
        out[i].distance_m = t->dist && t->n ? t->dist[k] : 1; out[i].gain = t->gain && t->n ? t->gain[k] : 1; }
    return n;
}
