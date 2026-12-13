/* Stream-decode a .upa to WAV one 1-second segment at a time.
 *   decode_wav in.upa out.wav [all|root|c0,c1,...]          (bit-exact; reports bytes read from the .upa) */
#include <underpressure_sdk.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static void w32(FILE *f, uint32_t v) { uint8_t b[4] = { v, v >> 8, v >> 16, v >> 24 }; fwrite(b, 1, 4, f); }
static void w16(FILE *f, uint16_t v) { uint8_t b[2] = { v, v >> 8 }; fwrite(b, 1, 2, f); }
int main(int argc, char **argv) {
    if (argc < 3) { fprintf(stderr, "usage: %s in.upa out.wav [all|root|c0,c1,...]\n", argv[0]); return 2; }
    UpaStream *s = upa_stream_open(argv[1]);
    if (!s) { fprintf(stderr, "open: %s\n", upa_stream_last_error()); return 1; }
    UpaStreamInfo in; upa_stream_info(s, &in);
    int32_t sel[64]; uint32_t n = 0; const char *spec = argc > 3 ? argv[3] : "all";
    if (!strcmp(spec, "all")) for (uint32_t c = 0; c < in.channels && n < 64; c++) sel[n++] = (int32_t)c;
    else if (!strcmp(spec, "root")) sel[n++] = UPA_SEL_ROOT;
    else for (char *p = (char *)spec; *p && n < 64; ) { sel[n++] = (int32_t)strtol(p, &p, 10); if (*p == ',') p++; }
    uint32_t nout = upa_stream_output_channels(s, sel, n);
    if (!nout) { fprintf(stderr, "selection: %s\n", upa_stream_last_error()); return 1; }
    uint32_t bps = in.format == UPA_FORMAT_FLOAT32 ? 4 : 3;
    size_t cap = (size_t)in.segment_samples * nout * bps; uint8_t *buf = malloc(cap);
    FILE *f = fopen(argv[2], "wb"); if (!f || !buf) { perror("out"); return 1; }
    uint64_t dl = in.total_samples * nout * bps;
    fwrite("RIFF", 1, 4, f); w32(f, (uint32_t)(36 + dl)); fwrite("WAVEfmt ", 1, 8, f); w32(f, 16);
    w16(f, in.format == UPA_FORMAT_FLOAT32 ? 3 : 1); w16(f, (uint16_t)nout); w32(f, in.sample_rate);
    w32(f, in.sample_rate * nout * bps); w16(f, (uint16_t)(nout * bps)); w16(f, (uint16_t)(bps * 8));
    fwrite("data", 1, 4, f); w32(f, (uint32_t)dl);
    for (uint32_t seg = 0; seg < in.segments; seg++) {
        uint64_t got = 0;
        if (upa_stream_decode_segment(s, seg, sel, n, buf, cap, &got)) { fprintf(stderr, "segment %u: %s\n", seg, upa_stream_last_error()); return 1; }
        fwrite(buf, 1, got * nout * bps, f);
    }
    fclose(f);
    printf("decoded %u segments, %u ch x %llu samples @ %u Hz (%u-bit), read %llu of %llu bytes (%.2f%%)\n", in.segments, nout,
        (unsigned long long)in.total_samples, in.sample_rate, in.bits_per_sample, (unsigned long long)upa_stream_bytes_read(s),
        (unsigned long long)in.file_size, 100.0 * upa_stream_bytes_read(s) / in.file_size);
    free(buf); upa_stream_close(s); return 0;
}
