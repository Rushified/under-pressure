/*
 * Transitional bridge: implements the underpressure_ext.h reader API on top of the v0.1 C ABI
 * (underpressure.h).  NOT for production: it decodes the selected channels to an unlinked temporary WAV
 * once and then serves segments from it.  It exists so that the FFmpeg demuxer's pcm mode can be tested
 * against today's libunderpressure.a.  upa_dec_* (packet decoder) are stubs that fail cleanly.
 * Apache-2.0.
 */
#define UPA_EXT_SHIM_IMPL
#define UPA_EXT_SHIM
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include "underpressure_ext.h"

typedef struct Ent {
    UpaReader *r; char *path; int owns_path;
    uint32_t nseg, seg_samples, nch_all; uint64_t total; uint32_t fmt;
    FILE *wav; int32_t *selkey; uint32_t nsel; uint32_t nout; long data_off;
    struct Ent *next;
} Ent;
static Ent *g_ents;
static char g_err[256];
static void seterr(const char *m) { snprintf(g_err, sizeof g_err, "%s", m); }
static Ent *find(const UpaReader *r) { Ent *e = g_ents; while (e && e->r != r) e = e->next; return e; }
static uint32_t rl32(const uint8_t *p) { return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24; }
static uint64_t rl64(const uint8_t *p) { return rl32(p) | (uint64_t)rl32(p + 4) << 32; }

static int parse_hdr(Ent *e, const char *path) {
    FILE *f = fopen(path, "rb"); uint8_t h[12]; if (!f) return -1;
    if (fread(h, 1, 12, f) != 12 || memcmp(h, "UPA1", 4)) { fclose(f); return -1; }
    uint32_t hl = rl32(h + 8); uint8_t *b = malloc(hl);
    memcpy(b, h, 12);
    if (!b || fread(b + 12, 1, hl - 12, f) != hl - 12) { free(b); fclose(f); return -1; }
    fclose(f);
    uint32_t fsz = rl32(b + 20), fps = rl32(b + 24); /* sr@12 fmt@16 prof@17 ch@18 frame@20 fps@24 total@28 nseg@36 */
    e->nseg = rl32(b + 36); e->total = rl64(b + 28); e->seg_samples = fsz * fps; e->fmt = b[16]; e->nch_all = b[18] | b[19] << 8;
    free(b); return 0;
}

UpaReader *upa_open_io(const UpaIO *io) {
    char *path = NULL; int owns = 0;
    if (!io) return NULL;
    if (io->path) path = strdup(io->path);
    else { /* spool the whole file */
        char tmpl[] = "/tmp/upa_shim_XXXXXX"; int fd = mkstemp(tmpl); if (fd < 0) { seterr("mkstemp"); return NULL; }
        uint8_t *buf = malloc(1 << 20); uint64_t off = 0;
        while (off < io->size) { size_t n = io->size - off > (1 << 20) ? (1 << 20) : (size_t)(io->size - off);
            if (io->read_at(io->opaque, off, buf, n) || write(fd, buf, n) != (ssize_t)n) { free(buf); close(fd); unlink(tmpl); seterr("spool failed"); return NULL; }
            off += n; }
        free(buf); close(fd); path = strdup(tmpl); owns = 1; }
    g_err[0] = 0;
    UpaReader *r = upa_open(path); if (!r) { if (owns) unlink(path); free(path); return NULL; }
    Ent *e = calloc(1, sizeof *e); e->r = r; e->path = path; e->owns_path = owns;
    if (parse_hdr(e, path)) { seterr("bad .upa header"); upa_close(r); if (owns) unlink(path); free(path); free(e); return NULL; }
    e->next = g_ents; g_ents = e; return r;
}
void upa_shim_close(UpaReader *r) {
    Ent **pp = &g_ents; while (*pp && (*pp)->r != r) pp = &(*pp)->next;
    Ent *e = *pp; if (e) { *pp = e->next; if (e->wav) fclose(e->wav); if (e->owns_path) unlink(e->path); free(e->path); free(e->selkey); free(e); }
    upa_close(r);
}
uint32_t upa_segment_count(const UpaReader *r) { Ent *e = find(r); return e ? e->nseg : 0; }
uint32_t upa_segment_samples(const UpaReader *r) { Ent *e = find(r); return e ? e->seg_samples : 0; }

static int ensure_wav(Ent *e, const int32_t *ch, uint32_t n) {
    if (e->wav && e->nsel == n && !memcmp(e->selkey, ch, n * 4)) return 0;
    if (e->wav) { fclose(e->wav); e->wav = NULL; }
    char tmpl[] = "/tmp/upa_shimw_XXXXXX"; int fd = mkstemp(tmpl); if (fd < 0) { seterr("mkstemp"); return -1; }
    close(fd); uint64_t br = 0;
    if (upa_decode_to_wav(e->r, tmpl, ch, n, &br) != 0) { unlink(tmpl); g_err[0] = 0; return -1; }
    e->wav = fopen(tmpl, "rb"); unlink(tmpl); if (!e->wav) { seterr("open wav"); return -1; }
    /* find the data chunk */
    uint8_t h[12]; if (fread(h, 1, 12, e->wav) != 12) { seterr("wav hdr"); return -1; }
    for (;;) { uint8_t c[8]; if (fread(c, 1, 8, e->wav) != 8) { seterr("no data chunk"); return -1; }
        if (!memcmp(c, "data", 4)) break;
        uint32_t sz = rl32(c + 4); fseek(e->wav, sz + (sz & 1), SEEK_CUR); }
    e->data_off = ftell(e->wav);
    free(e->selkey); e->selkey = malloc(n * 4); memcpy(e->selkey, ch, n * 4); e->nsel = n;
    e->nout = 0; for (uint32_t i = 0; i < n; i++) e->nout += ch[i] < 0 ? 2 : 1;
    return 0;
}
int32_t upa_decode_segment(UpaReader *r, uint32_t seg, const int32_t *channels, uint32_t n, uint8_t *out, size_t out_cap, uint64_t *out_samples) {
    Ent *e = find(r); if (!e) { seterr("unknown reader"); return -1; } g_err[0] = 0;
    if (seg >= e->nseg) { seterr("segment out of range"); return -1; }
    if (ensure_wav(e, channels, n)) return -1;
    uint64_t start = (uint64_t)seg * e->seg_samples, cnt = e->total - start < e->seg_samples ? e->total - start : e->seg_samples;
    size_t bps = e->fmt == UPA_FORMAT_FLOAT32 ? 4 : 3, bytes = cnt * e->nout * bps;
    if (bytes > out_cap) { seterr("output buffer too small"); return -1; }
    if (fseek(e->wav, e->data_off + (long)(start * e->nout * bps), SEEK_SET) || fread(out, 1, bytes, e->wav) != bytes) { seterr("short wav read"); return -1; }
    *out_samples = cnt; return 0;
}
UpaDecoder *upa_dec_open(const uint8_t *h, size_t n) { (void)h; (void)n; seterr("packet decoder not available in the v0.1 bridge"); return NULL; }
void upa_dec_close(UpaDecoder *d) { (void)d; }
uint32_t upa_dec_sample_rate(const UpaDecoder *d) { (void)d; return 0; }
uint32_t upa_dec_format(const UpaDecoder *d) { (void)d; return 0; }
int32_t upa_dec_packet_info(const UpaDecoder *d, const uint8_t *p, size_t n, uint32_t *s, uint32_t *c) { (void)d; (void)p; (void)n; (void)s; (void)c; return -1; }
int32_t upa_dec_decode(UpaDecoder *d, const uint8_t *p, size_t n, void *o, size_t c) { (void)d; (void)p; (void)n; (void)o; (void)c; return -1; }
