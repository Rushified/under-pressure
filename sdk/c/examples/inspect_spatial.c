/* Inspect the 3-level tree and the Level 3 spatial objects of a .upa.   inspect_spatial in.upa [seconds] */
#include <underpressure_sdk.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
/* Tiny scanner for one numeric array "key":[...] inside an object span; returns element idx (clamped). */
static int series_at(const char *obj, const char *end, const char *key, size_t idx, double *out) {
    char pat[64]; snprintf(pat, sizeof pat, "\"%s\":[", key);
    const char *p = strstr(obj, pat); if (!p || p > end) return -1; p += strlen(pat);
    double v = 0; size_t i = 0;
    while (*p && *p != ']') { char *e; v = strtod(p, &e); if (e == p) return -1; if (i++ == idx) break; p = e; if (*p == ',') p++; }
    *out = v; return 0;
}
int main(int argc, char **argv) {
    if (argc < 2) { fprintf(stderr, "usage: %s in.upa [seconds]\n", argv[0]); return 2; }
    UpaStream *s = upa_stream_open(argv[1]); if (!s) { fprintf(stderr, "open: %s\n", upa_stream_last_error()); return 1; }
    UpaStreamInfo in; upa_stream_info(s, &in);
    printf("%s: SDK %s / libunderpressure %s\n  %u ch, %u Hz, %u-bit %s, %.2f s, %u segments, %u branches, %llu bytes\n", argv[1], upa_sdk_version(), upa_version(),
        in.channels, in.sample_rate, in.bits_per_sample, in.format == UPA_FORMAT_FLOAT32 ? "float" : "int", (double)in.total_samples / in.sample_rate,
        in.segments, in.branches, (unsigned long long)in.file_size);
    if (in.root_a >= 0) printf("  Level 1 root = master pair %d,%d\n", in.root_a, in.root_b); else printf("  Level 1 root = stereo downmix\n");
    for (uint32_t b = 0; b < in.branches; b++) { uint32_t k, l; int32_t c; uint64_t by; char nm[128];
        upa_stream_branch(s, b, &k, &l, &c, &by, nm, sizeof nm);
        printf("  [%2u] L%u %-8s ch=%3d %10llu bytes (%5.2f%%)  %s\n", b, l, k == 0 ? "root" : k == 1 ? "channel" : "spatial", c, (unsigned long long)by, 100.0 * by / in.file_size, nm); }
    uint64_t b0 = upa_stream_bytes_read(s); size_t len = 0;
    const char *j = upa_stream_spatial_json(s, &len);
    if (!j) { printf("  no Level 3 spatial metadata\n"); upa_stream_close(s); return 0; }
    printf("Level 3 spatial JSON: %zu bytes rebuilt from %llu bytes read\n", len, (unsigned long long)(upa_stream_bytes_read(s) - b0));
    double secs = argc > 2 ? atof(argv[2]) : 3.0, rate = 0;
    const char *r = strstr(j, "\"metadata_frame_rate_hz\":"); if (r) rate = atof(r + 25);
    size_t fi = (size_t)(secs * rate);
    printf("  metadata rate %.0f Hz -> frame %zu at t=%.2f s\n", rate, fi, secs);
    const char *o = strstr(j, "\"objects\":["); int n = 0;
    for (const char *p = o ? strstr(o, "{\"channel\":") : NULL; p; p = strstr(p + 1, "{\"channel\":")) {
        const char *nx = strstr(p + 1, "{\"channel\":"), *end = nx ? nx : j + len;
        double az = 0, el = 0, di = 0, g = 0; int ch = atoi(p + 11);
        const char *nm = strstr(p, "\"name\":\""); char name[64] = "";
        if (nm && nm < end) { nm += 8; size_t k = 0; while (nm[k] && nm[k] != '"' && k < 63) { name[k] = nm[k]; k++; } name[k] = 0; }
        series_at(p, end, "azimuth_deg", fi, &az); series_at(p, end, "elevation_deg", fi, &el);
        series_at(p, end, "distance_m", fi, &di); series_at(p, end, "gain_linear", fi, &g);
        printf("  object %d ch%-3d %-20s az %7.2f  el %6.2f  dist %5.2f m  gain %.3f\n", n++, ch, name, az, el, di, g);
    }
    upa_stream_close(s); return 0;
}
