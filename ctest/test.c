#include "underpressure.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
static void w32(FILE *f, uint32_t v) { fwrite(&v, 4, 1, f); }
static void w16(FILE *f, uint16_t v) { fwrite(&v, 2, 1, f); }
int main(void) {
    const int ch = 3, sr = 96000, n = 96000 * 2 + 123;
    const uint32_t dl = (uint32_t)n * ch * 3;
    unsigned char *pcm = malloc(dl); uint32_t seed = 7;
    for (int t = 0; t < n; t++) for (int c = 0; c < ch; c++) {
        seed = seed * 1664525u + 1013904223u;
        int32_t v = (int32_t)(sin(t * 0.002 * (c + 1)) * 4000000.0) + (int32_t)(seed >> 22) - 512;
        unsigned char *p = pcm + ((size_t)t * ch + c) * 3; p[0] = v & 255; p[1] = (v >> 8) & 255; p[2] = (v >> 16) & 255; }
    FILE *f = fopen("/tmp/upa_c_in.wav", "wb");
    fwrite("RIFF", 1, 4, f); w32(f, 36 + dl); fwrite("WAVEfmt ", 1, 8, f); w32(f, 16); w16(f, 1); w16(f, ch); w32(f, sr); w32(f, sr * ch * 3); w16(f, ch * 3); w16(f, 24);
    fwrite("data", 1, 4, f); w32(f, dl); fwrite(pcm, 1, dl, f); fclose(f);
    printf("libunderpressure %s\n", upa_version());
    if (upa_encode_file("/tmp/upa_c_in.wav", "/tmp/upa_c.upa", NULL, 20.0, -1, -1) != 0) { printf("encode failed: %s\n", upa_last_error()); return 1; }
    UpaReader *r = upa_open("/tmp/upa_c.upa"); if (!r) { printf("open failed: %s\n", upa_last_error()); return 1; }
    printf("channels=%u rate=%u format=%u samples=%llu frame=%u branches=%u\n", upa_channels(r), upa_sample_rate(r), upa_format(r), (unsigned long long)upa_total_samples(r), upa_frame_size(r), upa_branch_count(r));
    int32_t all[3] = {0, 1, 2}, one[1] = {2}, root[1] = {-1}; uint64_t b_all = 0, b_one = 0, b_root = 0;
    if (upa_decode_to_wav(r, "/tmp/upa_c_out.wav", all, 3, &b_all) != 0) { printf("decode failed: %s\n", upa_last_error()); return 1; }
    upa_decode_to_wav(r, "/tmp/upa_c_one.wav", one, 1, &b_one); upa_decode_to_wav(r, "/tmp/upa_c_root.wav", root, 1, &b_root);
    upa_close(r);
    f = fopen("/tmp/upa_c_out.wav", "rb"); fseek(f, 0, SEEK_END); long sz = ftell(f); fseek(f, sz - dl, SEEK_SET);
    unsigned char *dec = malloc(dl); size_t got = fread(dec, 1, dl, f); fclose(f);
    int ok = got == dl && memcmp(dec, pcm, dl) == 0;
    printf("bit-exact=%s bytes_read all=%llu ch2=%llu root=%llu\n", ok ? "yes" : "NO", (unsigned long long)b_all, (unsigned long long)b_one, (unsigned long long)b_root);
    /* v1.1 levels: fast / default / max must all round-trip bit-exact */
    const char *ln[3] = {"fast", "default", "max"}; int lok = 1;
    for (int L = 0; L < 3; L++) {
        if (upa_encode_file_level("/tmp/upa_c_in.wav", "/tmp/upa_c_lv.upa", NULL, L, -1, -1) != 0) { printf("level %s encode failed: %s\n", ln[L], upa_last_error()); return 1; }
        UpaReader *q = upa_open("/tmp/upa_c_lv.upa"); uint64_t bq = 0;
        if (!q || upa_decode_to_wav(q, "/tmp/upa_c_lv.wav", all, 3, &bq) != 0) { printf("level %s decode failed\n", ln[L]); return 1; }
        upa_close(q); f = fopen("/tmp/upa_c_lv.wav", "rb"); fseek(f, 0, SEEK_END); sz = ftell(f); fseek(f, sz - dl, SEEK_SET);
        got = fread(dec, 1, dl, f); fclose(f); int e = got == dl && memcmp(dec, pcm, dl) == 0; lok &= e;
        printf("level %-7s bit-exact=%s bytes=%llu\n", ln[L], e ? "yes" : "NO", (unsigned long long)bq);
    }
    if (upa_encode_file_level("/tmp/upa_c_in.wav", "/tmp/upa_c_lv.upa", NULL, 7, -1, -1) == 0) { printf("bad level accepted\n"); return 1; }
    /* v1.2.1: 3-channel input uses the front-pair root, so ch2 (root-predicted) reads root + ch2 == everything */
    return ok && lok && b_one <= b_all && b_root < b_all ? 0 : 1;
}
