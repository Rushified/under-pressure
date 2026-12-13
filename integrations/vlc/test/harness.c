/*
 * In-process VLC harness for the .upa demux plugin.
 *
 * Boots a real libvlc/libvlccore instance (plugins found through VLC_PLUGIN_PATH), opens the
 * file with the real stream layer (vlc_stream_NewURL) and the real module loader
 * (demux_New(..., "any", ...) -> probes every demuxer, must pick "upa"), and drives the
 * plugin's Demux/Control callbacks with a capturing es_out_t:
 *
 *   full   : Demux() to EOF                          -> <prefix>.full.raw
 *   time   : DEMUX_SET_TIME(seek_s)  then to EOF      -> <prefix>.time.raw
 *   pos    : DEMUX_SET_POSITION(0.5) then to EOF      -> <prefix>.pos.raw
 *   back   : read 2 s, DEMUX_SET_TIME(1.0), read 1 s  -> <prefix>.back.raw
 *
 * It checks pts continuity / i_length / GET_TIME / GET_POSITION / GET_LENGTH and prints the
 * ES format and metadata.  Byte comparison against the reference decoder is done by cmp_pcm.py.
 *
 * usage: harness FILE.upa OUTPREFIX SEEK_SECONDS [vlc options, e.g. --upa-mode=root]
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <inttypes.h>
#include <vlc/vlc.h>
#include <vlc_common.h>
#include <vlc_demux.h>
#include <vlc_es_out.h>
#include <vlc_meta.h>
#include <vlc_stream.h>
#include <vlc_url.h>
#include <vlc_modules.h>

struct es_out_sys_t {
    FILE *f;
    es_format_t fmt;
    int nb_es;
    int64_t next_pts, first_pts;
    uint64_t samples, blocks;
    int errors;
};
static int fake_id;

static es_out_id_t *EsAdd(es_out_t *out, const es_format_t *fmt)
{
    es_out_sys_t *s = out->p_sys;
    s->nb_es++;
    es_format_Copy(&s->fmt, fmt);
    return (es_out_id_t *)&fake_id;
}
static int EsSend(es_out_t *out, es_out_id_t *id, block_t *b)
{
    es_out_sys_t *s = out->p_sys;
    (void)id;
    if (s->next_pts != INT64_MIN && b->i_pts != s->next_pts && !(b->i_flags & BLOCK_FLAG_DISCONTINUITY)) {
        fprintf(stderr, "pts gap: got %"PRId64" expected %"PRId64"\n", b->i_pts, s->next_pts);
        s->errors++;
    }
    if (s->first_pts == INT64_MIN) s->first_pts = b->i_pts;
    s->next_pts = b->i_pts + b->i_length;
    s->samples += b->i_nb_samples;
    s->blocks++;
    if (b->i_buffer != (size_t)b->i_nb_samples * s->fmt.audio.i_blockalign) {
        fprintf(stderr, "block size %zu != %u samples x %u\n", b->i_buffer, b->i_nb_samples, s->fmt.audio.i_blockalign);
        s->errors++;
    }
    if (s->f) fwrite(b->p_buffer, 1, b->i_buffer, s->f);
    block_Release(b);
    return VLC_SUCCESS;
}
static void EsDel(es_out_t *out, es_out_id_t *id) { (void)out; (void)id; }
static int EsControl(es_out_t *out, int q, va_list ap) { (void)out; (void)q; (void)ap; return VLC_SUCCESS; }

static void Reset(es_out_sys_t *s, const char *path)
{
    if (s->f) fclose(s->f);
    s->f = path ? fopen(path, "wb") : NULL;
    s->next_pts = s->first_pts = INT64_MIN;
    s->samples = s->blocks = 0;
}

static int g_fail;
#define CHECK(c, ...) do { if (!(c)) { printf("FAIL "); printf(__VA_ARGS__); printf("\n"); g_fail++; } } while (0)

static int RunToEof(demux_t *d, int64_t limit_us, es_out_sys_t *s)
{
    int r;
    while ((r = demux_Demux(d)) == VLC_DEMUXER_SUCCESS)
        if (limit_us >= 0 && s->first_pts != INT64_MIN && s->next_pts - s->first_pts >= limit_us)
            break;
    return r;
}

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc < 4) { fprintf(stderr, "usage: %s FILE.upa OUTPREFIX SEEK_SECONDS [vlc args]\n", argv[0]); return 2; }
    const char *file = argv[1], *prefix = argv[2];
    double seek_s = atof(argv[3]);
    const char *vargs[32] = { "--quiet", "--no-plugins-cache" };
    int nargs = 2;
    for (int i = 4; i < argc && nargs < 31; i++) vargs[nargs++] = argv[i];

    libvlc_instance_t *inst = libvlc_new(nargs, vargs);
    if (!inst) { printf("FAIL libvlc_new\n"); return 1; }
    /* libvlc_instance_t's first member is the libvlc_int_t (a vlc_object_t). */
    vlc_object_t *obj = VLC_OBJECT(*(libvlc_int_t **)inst);

    char *url = vlc_path2uri(file, NULL);
    stream_t *st = vlc_stream_NewURL(obj, url);
    CHECK(st, "vlc_stream_NewURL(%s)", url);
    if (!st) return 1;

    es_out_sys_t sys; memset(&sys, 0, sizeof(sys));
    es_out_t out = { EsAdd, EsSend, EsDel, EsControl, NULL, &sys };
    char path[4096];
    snprintf(path, sizeof(path), "%s.full.raw", prefix);
    Reset(&sys, path);

    demux_t *d = demux_New(obj, "any", file, st, &out);
    CHECK(d, "demux_New probe");
    if (!d) return 1;
    CHECK(d->p_module && !strcmp(module_get_object(d->p_module), "upa"), "probed module is '%s'", d->p_module ? module_get_object(d->p_module) : "?");
    printf("MODULE %s\n", module_get_object(d->p_module));
    if (strcmp(module_get_object(d->p_module), "upa")) {
        /* Not ours (e.g. a corrupt file the upa probe rejected and VLC's raw "es" demuxer took). */
        demux_Delete(d); libvlc_release(inst);
        return 3;
    }
    printf("ES count=%d codec=%4.4s rate=%u channels=%u bits=%u blockalign=%u physical=0x%x desc=\"%s\"\n",
           sys.nb_es, (const char *)&sys.fmt.i_codec, sys.fmt.audio.i_rate, sys.fmt.audio.i_channels,
           sys.fmt.audio.i_bitspersample, sys.fmt.audio.i_blockalign, sys.fmt.audio.i_physical_channels,
           sys.fmt.psz_description ? sys.fmt.psz_description : "");

    int64_t len = 0; bool can_seek = false;
    CHECK(demux_Control(d, DEMUX_GET_LENGTH, &len) == VLC_SUCCESS, "GET_LENGTH");
    CHECK(demux_Control(d, DEMUX_CAN_SEEK, &can_seek) == VLC_SUCCESS && can_seek, "CAN_SEEK");
    printf("LENGTH_US %"PRId64"\n", len);

    vlc_meta_t *meta = vlc_meta_New();
    if (demux_Control(d, DEMUX_GET_META, meta) == VLC_SUCCESS) {
        char **names = vlc_meta_CopyExtraNames(meta);
        for (int i = 0; names && names[i]; i++) {
            const char *v = vlc_meta_GetExtra(meta, names[i]);
            printf("META %s=%.80s%s\n", names[i], v, strlen(v) > 80 ? "..." : "");
            free(names[i]);
        }
        free(names);
    } else CHECK(0, "GET_META");
    vlc_meta_Delete(meta);

    /* 1. full decode */
    int r = RunToEof(d, -1, &sys);
    CHECK(r == VLC_DEMUXER_EOF, "full decode ended with %d", r);
    uint64_t total = sys.samples;
    double pos = 0;
    demux_Control(d, DEMUX_GET_POSITION, &pos);
    CHECK(pos == 1.0, "GET_POSITION at EOF = %f", pos);
    int64_t expect_len = (int64_t)(total / sys.fmt.audio.i_rate) * 1000000 + (int64_t)(total % sys.fmt.audio.i_rate) * 1000000 / sys.fmt.audio.i_rate;
    CHECK(len == expect_len, "GET_LENGTH %"PRId64" vs samples %"PRId64, len, expect_len);
    CHECK(sys.next_pts == VLC_TS_0 + len, "last pts+length %"PRId64" != length", sys.next_pts);
    printf("FULL samples=%"PRIu64" blocks=%"PRIu64"\n", total, sys.blocks);

    /* 2. DEMUX_SET_TIME */
    snprintf(path, sizeof(path), "%s.time.raw", prefix);
    Reset(&sys, path);
    int64_t t = (int64_t)(seek_s * 1000000.0 + 0.5), now = -1;
    CHECK(demux_Control(d, DEMUX_SET_TIME, t, true) == VLC_SUCCESS, "SET_TIME");
    demux_Control(d, DEMUX_GET_TIME, &now);
    CHECK(now == t, "GET_TIME after SET_TIME %"PRId64" != %"PRId64, now, t);
    RunToEof(d, -1, &sys);
    CHECK(sys.first_pts == VLC_TS_0 + t, "first pts after SET_TIME %"PRId64, sys.first_pts);
    printf("TIME seek_us=%"PRId64" samples=%"PRIu64"\n", t, sys.samples);

    /* 3. DEMUX_SET_POSITION(0.5) */
    snprintf(path, sizeof(path), "%s.pos.raw", prefix);
    Reset(&sys, path);
    CHECK(demux_Control(d, DEMUX_SET_POSITION, 0.5, true) == VLC_SUCCESS, "SET_POSITION");
    demux_Control(d, DEMUX_GET_POSITION, &pos);
    printf("POS position=%.6f start_sample=%"PRIu64"\n", pos, (uint64_t)(0.5 * (double)total + 0.5));
    RunToEof(d, -1, &sys);
    printf("POS samples=%"PRIu64"\n", sys.samples);

    /* 4. backward seek after partial playback */
    Reset(&sys, NULL);
    demux_Control(d, DEMUX_SET_TIME, (int64_t)0, true);
    RunToEof(d, 2000000, &sys);
    snprintf(path, sizeof(path), "%s.back.raw", prefix);
    Reset(&sys, path);
    CHECK(demux_Control(d, DEMUX_SET_TIME, (int64_t)1000000, true) == VLC_SUCCESS, "SET_TIME back");
    RunToEof(d, 1000000, &sys);
    printf("BACK samples=%"PRIu64"\n", sys.samples);
    CHECK(sys.errors == 0, "%d block errors", sys.errors);

    Reset(&sys, NULL);
    demux_Delete(d);
    es_format_Clean(&sys.fmt);
    free(url);
    libvlc_release(inst);
    printf("%s harness %s\n", g_fail ? "FAIL" : "PASS", file);
    return g_fail ? 1 : 0;
}
