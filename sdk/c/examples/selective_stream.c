/* Selective streaming through caller I/O (the shape of an HTTP Range client): every read_at() is one ranged GET.
 * Seeks to an exact sample, decodes the Level 1 root vs. one channel vs. all channels and prints the requests.
 *   selective_stream in.upa [seek_seconds] */
#include <underpressure_sdk.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct { FILE *f; unsigned requests; uint64_t bytes; int verbose; } Http;
static int32_t range_get(void *op, uint64_t off, void *buf, size_t len) {
    Http *h = op; h->requests++; h->bytes += len;
    if (h->verbose) printf("    GET Range: bytes=%llu-%llu\n", (unsigned long long)off, (unsigned long long)(off + len - 1));
    return fseek(h->f, (long)off, SEEK_SET) || fread(buf, 1, len, h->f) != len;
}
int main(int argc, char **argv) {
    if (argc < 2) { fprintf(stderr, "usage: %s in.upa [seek_seconds]\n", argv[0]); return 2; }
    Http h = { fopen(argv[1], "rb"), 0, 0, 1 }; if (!h.f) { perror(argv[1]); return 1; }
    fseek(h.f, 0, SEEK_END); UpaStreamIO io = { &h, (uint64_t)ftell(h.f), range_get, NULL };
    printf("open (header + tree index):\n");
    UpaStream *s = upa_stream_open_io(&io); if (!s) { fprintf(stderr, "open: %s\n", upa_stream_last_error()); return 1; }
    UpaStreamInfo in; upa_stream_info(s, &in);
    double t = argc > 2 ? atof(argv[2]) : 5.25; uint64_t pos = (uint64_t)(t * in.sample_rate);
    uint32_t seg = (uint32_t)(pos / in.segment_samples), off = (uint32_t)(pos % in.segment_samples);
    printf("%u ch, %u Hz, %u segments of %u samples; seek %.3f s -> sample %llu = segment %u + %u\n", in.channels, in.sample_rate,
        in.segments, in.segment_samples, t, (unsigned long long)pos, seg, off);
    float *buf = malloc(sizeof(float) * in.segment_samples * (in.channels + 2));
    int32_t root[1] = { UPA_SEL_ROOT }, last[1] = { (int32_t)in.channels - 1 }, all[64]; uint32_t na = 0;
    for (uint32_t c = 0; c < in.channels && c < 64; c++) all[na++] = (int32_t)c;
    struct { const char *name; const int32_t *sel; uint32_t n; } cases[3] = { { "Level 1 stereo root", root, 1 }, { "one channel (last)", last, 1 }, { "all channels", all, na } };
    for (int k = 0; k < 3; k++) {
        uint64_t r[64]; uint32_t np = 0, before = h.requests; uint64_t b0 = h.bytes, got = 0;
        upa_stream_segment_ranges(s, seg, cases[k].sel, cases[k].n, r, 32, &np);
        printf("%s: planned %u range(s)\n", cases[k].name, np);
        if (upa_stream_decode_segment_f32(s, seg, cases[k].sel, cases[k].n, buf, (size_t)in.segment_samples * (in.channels + 2), &got)) { fprintf(stderr, "decode: %s\n", upa_stream_last_error()); return 1; }
        uint32_t nout = upa_stream_output_channels(s, cases[k].sel, cases[k].n);
        printf("  -> %u request(s), %llu bytes, %u ch x %llu samples; sample @seek ch0 = %+.8f\n", h.requests - before,
            (unsigned long long)(h.bytes - b0), nout, (unsigned long long)got, buf[(size_t)off * nout]);
    }
    printf("total: %u requests, %llu of %llu bytes\n", h.requests, (unsigned long long)h.bytes, (unsigned long long)io.size);
    free(buf); upa_stream_close(s); fclose(h.f); return 0;
}
