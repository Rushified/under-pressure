/*
 * test_abi_bridge.c - verifies the exact C ABI calls used by libavformat/upadec.c (pcm mode) and
 * libavcodec/libunderpressuredec.c compile and behave against include/underpressure.h + underpressure_ext.h.
 *
 *   gcc -std=c99 -Wall -Wextra -Werror -I<prefix>/include [-DUPA_EXT_SHIM] test_abi_bridge.c -L<prefix>/lib -lunderpressure -lpthread -ldl -lm
 *
 * With the v0.1 library + compat/upa_ext_shim.c every check runs; once the native v0.2 symbols exist the same
 * test runs unchanged.  Exit code 0 = all bit-exact.
 */
#define _POSIX_C_SOURCE 200809L
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "underpressure_ext.h"

static void w32(FILE *f, uint32_t v) { fwrite(&v, 4, 1, f); }
static void w16(FILE *f, uint16_t v) { fwrite(&v, 2, 1, f); }

typedef struct { FILE *f; } FileIO;
static int32_t file_read_at(void *o, uint64_t off, void *buf, size_t len) {
    FileIO *io = o;
    return fseek(io->f, (long)off, SEEK_SET) || fread(buf, 1, len, io->f) != len;
}

int main(void) {
    const int ch = 3, sr = 48000, n = sr * 2 + 777;       /* 3 segments, last one partial */
    const uint32_t dl = (uint32_t)n * ch * 3;
    unsigned char *pcm = malloc(dl);
    uint32_t seed = 11;
    for (int t = 0; t < n; t++) for (int c = 0; c < ch; c++) {
        seed = seed * 1664525u + 1013904223u;
        int32_t v = (int32_t)(sin(t * 0.003 * (c + 1)) * 3000000.0) + (int32_t)(seed >> 23) - 256;
        unsigned char *p = pcm + ((size_t)t * ch + c) * 3; p[0] = v & 255; p[1] = (v >> 8) & 255; p[2] = (v >> 16) & 255;
    }
    FILE *f = fopen("/tmp/upa_bridge_in.wav", "wb");
    fwrite("RIFF", 1, 4, f); w32(f, 36 + dl); fwrite("WAVEfmt ", 1, 8, f); w32(f, 16); w16(f, 1); w16(f, ch); w32(f, sr);
    w32(f, sr * ch * 3); w16(f, ch * 3); w16(f, 24); fwrite("data", 1, 4, f); w32(f, dl); fwrite(pcm, 1, dl, f); fclose(f);

    int fails = 0;
    if (upa_encode_file("/tmp/upa_bridge_in.wav", "/tmp/upa_bridge.upa", NULL, 20.0, -1, -1) != 0) { printf("encode: %s\n", upa_last_error()); return 1; }

    for (int use_path_hint = 0; use_path_hint < 2; use_path_hint++) {
        FileIO fio; fio.f = fopen("/tmp/upa_bridge.upa", "rb");
        fseek(fio.f, 0, SEEK_END);
        UpaIO io = { &fio, (uint64_t)ftell(fio.f), file_read_at, use_path_hint ? "/tmp/upa_bridge.upa" : NULL };
        UpaReader *r = upa_open_io(&io);
        if (!r) { printf("open_io(path_hint=%d): %s\n", use_path_hint, upa_last_error()); return 1; }
        uint32_t nseg = upa_segment_count(r), ss = upa_segment_samples(r);
        printf("path_hint=%d: ch=%u rate=%u fmt=%u samples=%llu frame=%u nseg=%u seg_samples=%u\n", use_path_hint,
               upa_channels(r), upa_sample_rate(r), upa_format(r), (unsigned long long)upa_total_samples(r), upa_frame_size(r), nseg, ss);
        if (upa_channels(r) != (uint32_t)ch || upa_sample_rate(r) != (uint32_t)sr || upa_format(r) != UPA_FORMAT_INT24 ||
            upa_total_samples(r) != (uint64_t)n || nseg != 3 || ss != 48000) { puts("FAIL header"); fails++; }

        const int32_t sels[3][3] = { { 0, 1, 2 }, { 2, 0, 0 }, { -1, 0, 0 } };
        const uint32_t nsel[3] = { 3, 1, 1 };
        for (int k = 0; k < 3; k++) {
            uint32_t nout = 0; for (uint32_t i = 0; i < nsel[k]; i++) nout += sels[k][i] < 0 ? 2 : 1;
            /* reference: whole-file decode through the v0.1 ABI */
            uint64_t br = 0;
            if (upa_decode_to_wav(r, "/tmp/upa_bridge_ref.wav", sels[k], nsel[k], &br) != 0) { printf("ref: %s\n", upa_last_error()); return 1; }
            FILE *rf = fopen("/tmp/upa_bridge_ref.wav", "rb"); fseek(rf, 0, SEEK_END); long sz = ftell(rf);
            size_t tot = (size_t)n * nout * 3; unsigned char *ref = malloc(tot); fseek(rf, sz - (long)tot, SEEK_SET);
            if (fread(ref, 1, tot, rf) != tot) { puts("ref read"); return 1; } fclose(rf);
            size_t cap = (size_t)ss * nout * 3; uint8_t *buf = malloc(cap); int ok = 1; uint64_t total_n = 0;
            for (uint32_t s = nseg; s-- > 0;) {                    /* reverse order: segments are independently seekable */
                uint64_t got = 0;
                if (upa_decode_segment(r, s, sels[k], nsel[k], buf, cap, &got) != 0) { printf("seg %u: %s\n", s, upa_last_error()); ok = 0; break; }
                size_t off = (size_t)s * ss * nout * 3;
                if (off + got * nout * 3 > tot || memcmp(buf, ref + off, got * nout * 3)) { ok = 0; break; }
                total_n += got;
            }
            printf("  selection #%d (%u out ch): per-segment decode %s (%llu samples)\n", k, nout, ok && total_n == (uint64_t)n ? "bit-exact" : "MISMATCH", (unsigned long long)total_n);
            if (!ok || total_n != (uint64_t)n) fails++;
            free(buf); free(ref);
        }
        uint8_t tiny[4]; uint64_t got;
        if (upa_decode_segment(r, 0, sels[0], 3, tiny, sizeof tiny, &got) == 0) { puts("FAIL: undersized buffer accepted"); fails++; }
        if (upa_decode_segment(r, nseg, sels[0], 3, tiny, sizeof tiny, &got) == 0) { puts("FAIL: segment out of range accepted"); fails++; }
        upa_close(r); fclose(fio.f);
    }
    /* packet decoder entry points must at least link and refuse garbage cleanly */
    UpaDecoder *d = upa_dec_open((const uint8_t *)"nope", 4);
    printf("upa_dec_open(garbage) -> %s\n", d ? "NON-NULL (FAIL)" : "NULL (ok)");
    if (d) { upa_dec_close(d); fails++; }
    free(pcm);
    printf("%s\n", fails ? "FAILED" : "ALL OK");
    return fails != 0;
}
