/*
 * Minimal real CLAP host harness for UnderPressurePlayer.clap:
 * dlopen -> clap_entry -> factory -> create -> init -> load .upa (custom ext) -> activate -> real-time paced
 * process() at block sizes 64/128/256 with a host transport, checking against a reference decode of the same file:
 *   phase A  Level 1 root on the main port        (bit-exact float compare)
 *   phase B  switch Monitor -> All (param event)    (bed port, bit-exact after re-lock)
 *   phase C  host transport jump (seek) + gain -6.02 dB (re-lock exact, then gain ratio check)
 * (phases A-C run with "Stepped Start" OFF = strict full-branch bit-exact mode)
 * plus a stepped-start test (v1.2.1): start + host seek in All mode with Stepped Start ON vs OFF -> host-observed
 * time-to-first-audio, Level 1 root bit-exact before promotion, click-free equal-power crossfade, full Level 2 bed
 * bit-exact after promotion, 0 audio-thread allocations,
 * plus: per-call process() time, heap allocations on the audio thread (malloc interposed), read-only spatial
 * parameter events, state save/load round trip.
 *   clap_host_test UnderPressurePlayer.clap file.upa [file2.upa ...]
 */
#define _GNU_SOURCE
#include <clap/clap.h>
#include <dlfcn.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <underpressure_sdk.h>
#include "../upa_clap_ext.h"

/* ---- heap allocation counter for the audio thread ---- */
static _Thread_local int g_rt; static unsigned long g_rt_allocs;
#ifndef __APPLE__
extern void *__libc_malloc(size_t); extern void *__libc_calloc(size_t, size_t); extern void *__libc_realloc(void *, size_t);
void *malloc(size_t n) { if (g_rt) g_rt_allocs++; return __libc_malloc(n); }
void *calloc(size_t a, size_t b) { if (g_rt) g_rt_allocs++; return __libc_calloc(a, b); }
void *realloc(void *p, size_t n) { if (g_rt) g_rt_allocs++; return __libc_realloc(p, n); }
#else
/* macOS (two-level namespace) has no glibc-style malloc interposition: the allocation counter stays 0 there, so the
   'audio-thread heap allocs' check is only meaningful on Linux (CI: Linux CLAP job). */
#endif

static uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }
#ifdef __APPLE__
/* macOS has no clock_nanosleep: sleep the remaining time relative to now_ns() (same monotonic clock). */
static void sleep_until(uint64_t ns) { uint64_t n = now_ns(); if (ns <= n) return; uint64_t d = ns - n; struct timespec t = { (time_t)(d / 1000000000ull), (long)(d % 1000000000ull) }; nanosleep(&t, NULL); }
#else
static void sleep_until(uint64_t ns) { struct timespec t = { (time_t)(ns / 1000000000ull), (long)(ns % 1000000000ull) }; clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &t, NULL); }
#endif

/* ---- host ---- */
static const void *h_ext(const clap_host_t *h, const char *id) { (void)h; (void)id; return NULL; }
static void h_noop(const clap_host_t *h) { (void)h; }
static const clap_host_t k_host = { CLAP_VERSION_INIT, NULL, "upa-clap-host-test", "Under Pressure", "", "1.2.1", h_ext, h_noop, h_noop, h_noop };

typedef struct { clap_event_param_value_t ev[4]; uint32_t n; } InEv;
static uint32_t in_size(const clap_input_events_t *l) { return ((const InEv *)l->ctx)->n; }
static const clap_event_header_t *in_get(const clap_input_events_t *l, uint32_t i) { return &((const InEv *)l->ctx)->ev[i].header; }
typedef struct { unsigned long n; double last[64]; } OutEv;
static bool out_push(const clap_output_events_t *l, const clap_event_header_t *h) {
    OutEv *o = l->ctx; o->n++;
    if (h->type == CLAP_EVENT_PARAM_VALUE) { const clap_event_param_value_t *e = (const void *)h; if (e->param_id < 64) o->last[e->param_id] = e->value; }
    return true;
}
static void param(InEv *in, clap_id id, double v) {
    clap_event_param_value_t *e = &in->ev[in->n++]; memset(e, 0, sizeof *e);
    e->header.size = sizeof *e; e->header.space_id = CLAP_CORE_EVENT_SPACE_ID; e->header.type = CLAP_EVENT_PARAM_VALUE;
    e->param_id = id; e->note_id = -1; e->port_index = -1; e->channel = -1; e->key = -1; e->value = v;
}
typedef struct { char buf[2048]; size_t n, r; } Mem;
static int64_t ms_write(const clap_ostream_t *s, const void *b, uint64_t n) { Mem *m = s->ctx; if (m->n + n > sizeof m->buf) return -1; memcpy(m->buf + m->n, b, n); m->n += n; return (int64_t)n; }
static int64_t ms_read(const clap_istream_t *s, void *b, uint64_t n) { Mem *m = s->ctx; if (n > m->n - m->r) n = m->n - m->r; memcpy(b, m->buf + m->r, n); m->r += n; return (int64_t)n; }

static float *decode_ref(const char *path, int all, uint32_t *nout, UpaStreamInfo *in) {
    UpaStream *s = upa_stream_open(path); upa_stream_info(s, in); upa_stream_set_threads(s, 4);
    int32_t sel[16]; uint32_t n = 0; if (all) { for (uint32_t c = 0; c < in->channels && c < 16; c++) sel[n++] = (int32_t)c; } else sel[n++] = UPA_SEL_ROOT;
    *nout = upa_stream_output_channels(s, sel, n);
    float *ref = malloc(sizeof(float) * in->total_samples * *nout), *seg = malloc(sizeof(float) * in->segment_samples * *nout);
    for (uint32_t g = 0; g < in->segments; g++) { uint64_t got = 0;
        if (upa_stream_decode_segment_f32(s, g, sel, n, seg, (size_t)in->segment_samples * *nout, &got)) { fprintf(stderr, "ref: %s\n", upa_stream_last_error()); exit(1); }
        memcpy(ref + (uint64_t)g * in->segment_samples * *nout, seg, sizeof(float) * got * *nout); }
    free(seg); upa_stream_close(s); return ref;
}

#define P_STEP_ID (4 + 3 * 8) /* "Stepped Start" */

/* Stepped start test: All mode, B = 128, real-time paced. Start at 0, play 1.5 s, host jump to 55% + 101, play 1.5 s.
   Returns failures; prints host-observed time-to-first-audio and promotion latency for start and seek. */
static int stepped_test(const clap_plugin_factory_t *fac, const clap_plugin_descriptor_t *d, const char *path, int stepped,
                        const float *rroot, const float *rall, uint32_t na, const UpaStreamInfo *info, double res[4]) {
    const uint32_t B = 128; const double sr = info->sample_rate; int fails = 0;
    const clap_plugin_t *pl = fac->create_plugin(fac, &k_host, d->id); pl->init(pl);
    const upa_clap_plugin_file_t *fx = pl->get_extension(pl, UPA_CLAP_EXT_FILE);
    float *mb[2], *bb[16]; for (int c = 0; c < 2; c++) mb[c] = calloc(B, sizeof(float)); for (int c = 0; c < 16; c++) bb[c] = calloc(B, sizeof(float));
    clap_audio_buffer_t outs[2]; memset(outs, 0, sizeof outs); outs[0].data32 = mb; outs[0].channel_count = 2; outs[1].data32 = bb; outs[1].channel_count = 16;
    InEv iev; OutEv oev; memset(&oev, 0, sizeof oev); clap_input_events_t in = { &iev, in_size, in_get }; clap_output_events_t out = { &oev, out_push };
    clap_event_transport_t tr; memset(&tr, 0, sizeof tr); tr.header.size = sizeof tr; tr.header.space_id = CLAP_CORE_EVENT_SPACE_ID; tr.header.type = CLAP_EVENT_TRANSPORT;
    tr.flags = CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_IS_PLAYING; tr.tempo = 120;
    clap_process_t pr; memset(&pr, 0, sizeof pr); pr.frames_count = B; pr.transport = &tr; pr.audio_outputs = outs; pr.audio_outputs_count = 2; pr.in_events = &in; pr.out_events = &out;
    /* set mode + stepped BEFORE load so the very first start is a stepped start in All mode */
    iev.n = 0; param(&iev, 1, 1.0); param(&iev, P_STEP_ID, stepped ? 1.0 : 0.0);
    const clap_plugin_params_t *px = pl->get_extension(pl, CLAP_EXT_PARAMS); px->flush(pl, &in, &out);
    if (!pl->activate(pl, sr, 1, B) || !pl->start_processing(pl)) { printf("activate failed\n"); return 1; }
    const uint64_t starts[2] = { 0, (uint64_t)(info->total_samples * 0.55) + 101 };
    unsigned long allocs0 = g_rt_allocs;
    for (int k = 0; k < 2; k++) {
        if (k == 0) { if (!fx->load(pl, path)) { printf("load failed\n"); return 1; } }
        uint64_t hs = starts[k], end = hs + (uint64_t)(1.5 * sr); long first = -1, exact_from = -1, blk = 0;
        unsigned long root_ok = 0, root_bad = 0, full_ok = 0, full_bad = 0; double max_step = 0, ref_step = 0; float prev[16] = { 0 }; int have_prev = 0;
        uint64_t t_next = now_ns(); const uint64_t blk_ns = (uint64_t)(1e9 * B / sr);
        for (; hs + B <= end && hs + B <= info->total_samples; hs += B, blk++) {
            iev.n = 0; tr.song_pos_seconds = (clap_sectime)llround((double)hs / sr * (double)CLAP_SECTIME_FACTOR); pr.steady_time = (int64_t)hs;
            sleep_until(t_next); t_next += blk_ns;
            g_rt = 1; pl->process(pl, &pr); g_rt = 0;
            int silent = 1; for (uint32_t c = 0; c < na && silent; c++) for (uint32_t t = 0; t < B; t++) if (bb[c][t] != 0.0f) { silent = 0; break; }
            if (silent && first < 0) continue;
            if (first < 0) first = blk;
            int is_full = 1, is_root = 1;
            for (uint32_t t = 0; t < B; t++) for (uint32_t c = 0; c < na; c++) {
                float v = bb[c][t], rf = rall[(hs + t) * na + c], rr = c < 2 ? rroot[(hs + t) * 2 + c] : 0.0f;
                if (v != rf) { is_full = 0; } if (v != rr) { is_root = 0; }
                if (have_prev || t) { float pv = t ? bb[c][t - 1] : prev[c]; double st = fabs((double)v - pv); if (st > max_step) max_step = st;
                    double a = fabs((double)rf - (t ? rall[(hs + t - 1) * na + c] : rall[(hs + t - 1) * na + c])); double b = c < 2 ? fabs((double)rr - rroot[(hs + t - 1) * 2 + c]) : 0;
                    if (a + b > ref_step) ref_step = a + b; } }
            for (uint32_t c = 0; c < na; c++) { prev[c] = bb[c][B - 1]; } have_prev = 1;
            if (is_full) { full_ok++; if (exact_from < 0) exact_from = blk; } else if (exact_from >= 0) full_bad++;
            if (exact_from < 0) { if (is_root) root_ok++; else root_bad++; }
        }
        double ttfa = first < 0 ? -1 : 1000.0 * first * B / sr, prom = exact_from < 0 ? -1 : 1000.0 * exact_from * B / sr;
        res[2 * k] = ttfa; res[2 * k + 1] = prom;
        int clickfree = max_step <= ref_step * 1.0001 + 1e-6;
        printf("   %-8s %-5s first audio after %5.1f ms (%2ld blk), full L2 bit-exact from %6.1f ms; pre-promotion blocks root-exact %lu, crossfade %lu; bit-exact after: %lu/%lu; max step %.4f <= bound %.4f %s\n",
            stepped ? "stepped" : "strict", k ? "seek" : "start", ttfa, first, prom, root_ok, root_bad, full_ok, full_ok + full_bad, max_step, ref_step, clickfree ? "(click-free)" : "(CLICK)");
        if (first < 0 || exact_from < 0 || full_bad || !clickfree) fails++;
        if (stepped && ((double)root_bad > 15e-3 * sr / B + 2 || !root_ok || first >= exact_from)) fails++;   /* root-exact first, then only the ~15 ms crossfade */
        if (!stepped && root_ok + root_bad) fails++;                      /* strict: full bed from the first sample */
    }
    unsigned long allocs = g_rt_allocs - allocs0; printf("   %-8s audio-thread heap allocs: %lu\n", stepped ? "stepped" : "strict", allocs); if (allocs) fails++;
    pl->stop_processing(pl); pl->deactivate(pl); pl->destroy(pl);
    for (int c = 0; c < 2; c++) { free(mb[c]); } for (int c = 0; c < 16; c++) { free(bb[c]); }
    return fails;
}

typedef struct { unsigned long blocks, checked, mismatched, silent, nonzero_samples; double max_ns, sum_ns; unsigned long relock_blocks; } Phase;

int main(int argc, char **argv) {
    if (argc < 3) { fprintf(stderr, "usage: %s UnderPressurePlayer.clap file.upa [...]\n", argv[0]); return 2; }
    void *so = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL); if (!so) { fprintf(stderr, "dlopen: %s\n", dlerror()); return 1; }
    const clap_plugin_entry_t *entry = dlsym(so, "clap_entry"); if (!entry || !entry->init(argv[1])) { fprintf(stderr, "no clap_entry\n"); return 1; }
    const clap_plugin_factory_t *fac = entry->get_factory(CLAP_PLUGIN_FACTORY_ID);
    const clap_plugin_descriptor_t *d = fac->get_plugin_descriptor(fac, 0);
    printf("loaded %s: CLAP %u.%u.%u, plugin \"%s\" (%s) v%s\n", argv[1], entry->clap_version.major, entry->clap_version.minor, entry->clap_version.revision, d->name, d->id, d->version);
    int fails = 0;
    for (int fi = 2; fi < argc; fi++) {
        UpaStreamInfo info; uint32_t nr, na; float *rroot = decode_ref(argv[fi], 0, &nr, &info), *rall = decode_ref(argv[fi], 1, &na, &info);
        const double sr = info.sample_rate;
        printf("\n== %s: %u ch, %.0f Hz, %.2f s (reference: %u-ch root, %u-ch bed)\n", argv[fi], info.channels, sr, info.total_samples / sr, nr, na);
        const uint32_t sizes[3] = { 64, 128, 256 };
        for (int bi = 0; bi < 3; bi++) {
            const uint32_t B = sizes[bi];
            const clap_plugin_t *pl = fac->create_plugin(fac, &k_host, d->id);
            if (!pl || !pl->init(pl)) { printf("create/init failed\n"); return 1; }
            const upa_clap_plugin_file_t *fx = pl->get_extension(pl, UPA_CLAP_EXT_FILE);
            const clap_plugin_params_t *px = pl->get_extension(pl, CLAP_EXT_PARAMS);
            const clap_plugin_audio_ports_t *apx = pl->get_extension(pl, CLAP_EXT_AUDIO_PORTS);
            const clap_plugin_state_t *stx = pl->get_extension(pl, CLAP_EXT_STATE);
            const clap_plugin_latency_t *lx = pl->get_extension(pl, CLAP_EXT_LATENCY);
            if (!fx || !px || !apx || !stx || !lx) { printf("missing extension\n"); return 1; }
            if (!fx->load(pl, argv[fi])) { printf("load failed: %s\n", fx->last_error(pl)); return 1; }
            if (!pl->activate(pl, sr, 1, B) || !pl->start_processing(pl)) { printf("activate failed\n"); return 1; }
            clap_audio_port_info_t p0, p1; apx->get(pl, 0, false, &p0); apx->get(pl, 1, false, &p1);
            if (bi == 0) { clap_param_info_t pi; px->get_info(pl, 4, &pi);
                printf("   ports: \"%s\" %u ch, \"%s\" %u ch; %u params (e.g. \"%s\" / \"%s\"); latency %u samples\n", p0.name, p0.channel_count, p1.name, p1.channel_count,
                    px->count(pl), pi.name, pi.module, lx->get(pl)); }
            float *mb[2], *bb[16]; for (int c = 0; c < 2; c++) mb[c] = calloc(B, sizeof(float)); for (int c = 0; c < 16; c++) bb[c] = calloc(B, sizeof(float));
            clap_audio_buffer_t outs[2]; memset(outs, 0, sizeof outs);
            outs[0].data32 = mb; outs[0].channel_count = 2; outs[1].data32 = bb; outs[1].channel_count = 16;
            InEv iev; OutEv oev; memset(&oev, 0, sizeof oev);
            clap_input_events_t in = { &iev, in_size, in_get }; clap_output_events_t out = { &oev, out_push };
            clap_event_transport_t tr; memset(&tr, 0, sizeof tr);
            tr.header.size = sizeof tr; tr.header.space_id = CLAP_CORE_EVENT_SPACE_ID; tr.header.type = CLAP_EVENT_TRANSPORT;
            tr.flags = CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_IS_PLAYING; tr.tempo = 120;
            clap_process_t pr; memset(&pr, 0, sizeof pr);
            pr.frames_count = B; pr.transport = &tr; pr.audio_outputs = outs; pr.audio_outputs_count = 2; pr.in_events = &in; pr.out_events = &out;
            Phase ph[3]; memset(ph, 0, sizeof ph);
            const uint64_t seek_to = (uint64_t)(info.total_samples * 0.62) + 37; const float g = powf(10.0f, -6.0206f / 20.0f);
            uint64_t hs = 0, lens[3] = { (uint64_t)(1.5 * sr), (uint64_t)(1.5 * sr), (uint64_t)(1.0 * sr) };
            uint64_t t_next = now_ns(); const uint64_t blk_ns = (uint64_t)(1e9 * B / sr); double gain_err = 0; unsigned long gain_checked = 0;
            for (int phase = 0; phase < 3; phase++) {
                Phase *P = &ph[phase]; uint64_t end = hs + lens[phase]; int relocked = 0, after = 0;
                if (phase == 2) hs = seek_to, end = hs + lens[phase];
                for (; hs + B <= end && hs + B <= info.total_samples; hs += B) {
                    iev.n = 0;
                    if (phase == 0 && P->blocks == 0) param(&iev, P_STEP_ID, 0.0); /* strict full-branch mode */
                    if (phase == 1 && P->blocks == 0) param(&iev, 1 /* Monitor */, 1.0);
                    if (phase == 2 && relocked && after == 20) param(&iev, 0 /* Gain */, -6.0206);
                    tr.song_pos_seconds = (clap_sectime)llround((double)hs / sr * (double)CLAP_SECTIME_FACTOR);
                    pr.steady_time = (int64_t)hs;
                    sleep_until(t_next); t_next += blk_ns;
                    g_rt = 1; uint64_t t0 = now_ns(); pl->process(pl, &pr); uint64_t dt = now_ns() - t0; g_rt = 0;
                    P->blocks++; P->sum_ns += (double)dt; if (dt > P->max_ns) P->max_ns = (double)dt;
                    int all = phase > 0; float **o = all ? bb : mb; uint32_t nc = all ? na : nr; const float *ref = all ? rall : rroot;
                    int silent = 1; for (uint32_t c = 0; c < nc && silent; c++) for (uint32_t t = 0; t < B; t++) if (o[c][t] != 0.0f) { silent = 0; break; }
                    if (silent) { P->silent++; if (!relocked) P->relock_blocks++; continue; }
                    relocked = 1; after++;
                    int gained = phase == 2 && after > 21; int mism = 0;
                    for (uint32_t c = 0; c < nc; c++) for (uint32_t t = 0; t < B; t++) {
                        float r = ref[(hs + t) * nc + c], v = o[c][t]; if (v != 0.0f) P->nonzero_samples++;
                        if (gained) { double e = fabs((double)v - (double)r * g); if (e > gain_err) gain_err = e; gain_checked++; }
                        else if (!(phase == 2 && after == 21) && v != r) mism++; }
                    if (!(phase == 2 && after >= 21)) P->checked++;
                    if (mism) P->mismatched++;
                }
            }
            unsigned long allocs = g_rt_allocs; g_rt_allocs = 0;
            double objv[3] = { 0, 0, 0 }; px->get_value(pl, 4, &objv[0]); px->get_value(pl, 4 + 1, &objv[1]); px->get_value(pl, 4 + 2, &objv[2]);
            double posv = 0; px->get_value(pl, 3, &posv);
            static const char *nm[3] = { "A root (main port)", "B mode->All (bed)", "C seek+gain (bed)" };
            printf("-- block %3u (%.3f ms @ %.0f Hz) --\n", B, 1000.0 * B / sr, sr);
            for (int k = 0; k < 3; k++) {
                printf("   %-20s blocks %5lu  bit-exact %5lu/%-5lu  re-lock %2lu blk (%.1f ms)  nonzero %8lu  process() avg %6.1f us max %6.1f us\n", nm[k], ph[k].blocks,
                    ph[k].checked - ph[k].mismatched, ph[k].checked, ph[k].relock_blocks, 1000.0 * ph[k].relock_blocks * B / sr, ph[k].nonzero_samples,
                    ph[k].sum_ns / ph[k].blocks / 1e3, ph[k].max_ns / 1e3);
                if (ph[k].mismatched || !ph[k].checked || !ph[k].nonzero_samples) fails++;
            }
            printf("   gain -6.02 dB: max |out - ref*%.6f| = %.3g over %lu samples; audio-thread heap allocs: %lu; host position %.3f s (seek target %.4f s)\n",
                g, gain_err, gain_checked, allocs, posv, (double)seek_to / sr);
            printf("   read-only param events %lu; Object 1 az/el/dist now = %.1f / %.1f / %.2f\n", oev.n, objv[0], objv[1], objv[2]);
            if (allocs || gain_err > 1e-6 || !gain_checked) fails++;
            pl->stop_processing(pl); pl->deactivate(pl);
            if (bi == 2) { /* state round trip into a fresh instance */
                Mem m; memset(&m, 0, sizeof m); clap_ostream_t os = { &m, ms_write }; clap_istream_t is = { &m, ms_read };
                int ok = stx->save(pl, &os); const clap_plugin_t *p2 = fac->create_plugin(fac, &k_host, d->id); p2->init(p2);
                const clap_plugin_state_t *st2 = p2->get_extension(p2, CLAP_EXT_STATE); const clap_plugin_params_t *px2 = p2->get_extension(p2, CLAP_EXT_PARAMS);
                ok = ok && st2->load(p2, &is); double mv = -1, gv = 0; px2->get_value(p2, 1, &mv); px2->get_value(p2, 0, &gv);
                const upa_clap_plugin_file_t *fx2 = p2->get_extension(p2, UPA_CLAP_EXT_FILE);
                printf("   state round trip: %s (%zu bytes; mode %.0f, gain %.2f dB, file %s)\n", ok && mv == 1 && fx2->path(p2) ? "OK" : "FAILED", m.n, mv, gv, fx2->path(p2) ? "reloaded" : "missing");
                if (!(ok && mv == 1)) fails++;
                p2->destroy(p2);
            }
            pl->destroy(pl); for (int c = 0; c < 2; c++) free(mb[c]); for (int c = 0; c < 16; c++) free(bb[c]);
        }
        { double rs[4], rt[4]; printf("-- stepped start (All mode, block 128, real-time paced) --\n");
          fails += stepped_test(fac, d, argv[fi], 0, rroot, rall, na, &info, rt);
          fails += stepped_test(fac, d, argv[fi], 1, rroot, rall, na, &info, rs);
          printf("   time-to-first-audio: start %.1f -> %.1f ms, seek %.1f -> %.1f ms (strict -> stepped); stepped promotion to full L2 at %.1f / %.1f ms\n", rt[0], rs[0], rt[2], rs[2], rs[1], rs[3]); }
        free(rroot); free(rall);
    }
    entry->deinit(); dlclose(so);
    printf("\n%s (%d failure(s))\n", fails ? "FAILED" : "ALL CLAP HOST TESTS PASSED", fails); return fails != 0;
}
