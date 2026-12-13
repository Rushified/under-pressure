/* libunderpressure v1.2.1 (+ streaming ABI, UPA_STREAMING_ABI 1) - Under Pressure (.upa) lossless tree audio codec. Apache-2.0. */
#ifndef UNDERPRESSURE_H
#define UNDERPRESSURE_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct UpaReader UpaReader;
#define UPA_FORMAT_INT24 1
#define UPA_FORMAT_FLOAT32 2
const char *upa_version(void);
const char *upa_last_error(void);
/* spatial_json may be NULL; frame_ms <= 0 uses 20 ms; root_a/root_b >= 0 = that master pair is the Level 1 root;
   UPA_ROOT_AUTO (-1, any negative) = stereo input -> pair 0,1 (no redundant Level 2 branches), mono/multichannel -> downmix;
   UPA_ROOT_DOWNMIX (-2) = force the stereo downmix root. Returns 0 on success. */
#define UPA_ROOT_AUTO    (-1)
#define UPA_ROOT_DOWNMIX (-2)
int32_t upa_encode_file(const char *in_wav, const char *out_upa, const char *spatial_json, double frame_ms, int32_t root_a, int32_t root_b);
/* Encoder levels for upa_encode_file_level(): LMS cascade preset ceiling (+ long frames for max). upa_encode_file() = default. */
#define UPA_LEVEL_FAST    0 /* LMS presets 1-5 */
#define UPA_LEVEL_DEFAULT 1 /* LMS presets 1-6 */
#define UPA_LEVEL_MAX     2 /* LMS presets 1-8, ~170.7 ms frames at 96 kHz */
int32_t upa_encode_file_level(const char *in_wav, const char *out_upa, const char *spatial_json, int32_t level, int32_t root_a, int32_t root_b);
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
/* ---- streaming ABI (UPA_STREAMING_ABI 1, additive; same contract as underpressure_ext.h, UPA_EXT_API_VERSION 1) ---- */
#define UPA_STREAMING_ABI 1
#ifndef UPA_EXT_API_VERSION
#define UPA_EXT_API_VERSION 1
#endif
/* Caller-supplied I/O (AVIOContext, VLC stream_t, HTTP Range reader, memory). */
typedef struct UpaIO {
    void       *opaque;
    uint64_t    size;       /* total .upa size in bytes (0 = unknown) */
    /* Read exactly len bytes at absolute offset off. Return 0 on success, non-zero on error / EOF. */
    int32_t   (*read_at)(void *opaque, uint64_t off, void *buf, size_t len);
    /* Optional local path of the same bytes; used only when read_at is NULL. */
    const char *path;
} UpaIO;
/* Like upa_open() but reads only through io->read_at (header + index on open). io is copied; opaque must outlive the reader. */
UpaReader *upa_open_io(const UpaIO *io);
uint32_t upa_segment_count(const UpaReader *r);
uint32_t upa_segment_samples(const UpaReader *r);
/* Bytes read from the .upa by this reader so far (header + index + decoded branch ranges). */
uint64_t upa_bytes_read(const UpaReader *r);
/* Decode ONE segment: channels[i] = -1 is the Level 1 stereo root (2 output ch), else a master channel index.
 * Output: interleaved packed little-endian PCM as in a WAV data chunk (3 bytes INT24 / 4 bytes FLOAT32).
 * out_cap in bytes; *out_samples = samples per channel written. Reads only that segment's needed branch bytes.
 * Returns 0 on success. One reader per thread. */
int32_t upa_decode_segment(UpaReader *r, uint32_t seg, const int32_t *channels, uint32_t n,
                           uint8_t *out, size_t out_cap, uint64_t *out_samples);
/* UPK1 packet decoder (packet layout: see underpressure_ext.h / integrations/ffmpeg/README.md). */
typedef struct UpaDecoder UpaDecoder;
UpaDecoder *upa_dec_open(const uint8_t *header, size_t header_len);
void        upa_dec_close(UpaDecoder *d);
uint32_t    upa_dec_sample_rate(const UpaDecoder *d);
uint32_t    upa_dec_format(const UpaDecoder *d);
int32_t     upa_dec_packet_info(const UpaDecoder *d, const uint8_t *pkt, size_t pkt_len, uint32_t *out_samples, uint32_t *out_channels);
/* Output: interleaved 32-bit words; INT24 = MSB-aligned int32 (sample << 8), FLOAT32 = float. */
int32_t     upa_dec_decode(UpaDecoder *d, const uint8_t *pkt, size_t pkt_len, void *out, size_t out_cap_bytes);
#ifdef __cplusplus
}
#endif
#endif
