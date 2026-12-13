/* libunderpressure v1.2.1 - path-based C ABI subset re-exported by the SDK (full header incl. streaming ABI: include/underpressure.h). Under Pressure (.upa) lossless tree audio codec. Apache-2.0. */
#ifndef UNDERPRESSURE_H
#define UNDERPRESSURE_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct UpaReader UpaReader;
#define UPA_FORMAT_INT24 1
#define UPA_FORMAT_FLOAT32 2
const char *upa_version(void);
const char *upa_last_error(void);
/* spatial_json may be NULL; frame_ms <= 0 uses 20 ms; root_a/root_b < 0 = stereo downmix root, else master pair. Returns 0 on success. */
int32_t upa_encode_file(const char *in_wav, const char *out_upa, const char *spatial_json, double frame_ms, int32_t root_a, int32_t root_b);
UpaReader *upa_open(const char *path);
void upa_close(UpaReader *r);
uint32_t upa_channels(const UpaReader *r);
uint32_t upa_sample_rate(const UpaReader *r);
uint32_t upa_format(const UpaReader *r);
uint64_t upa_total_samples(const UpaReader *r);
uint32_t upa_frame_size(const UpaReader *r);
uint32_t upa_branch_count(const UpaReader *r);
/* channels[i] = -1 selects the Level 1 stereo root. Only the needed branch byte ranges are read. Returns 0 on success. */
int32_t upa_decode_to_wav(UpaReader *r, const char *out_wav, const int32_t *channels, uint32_t n, uint64_t *bytes_read);
#ifdef __cplusplus
}
#endif
#endif
