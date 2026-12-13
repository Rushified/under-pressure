/*
 * libunderpressure - PROPOSED v0.2 streaming ABI additions (consumed by the FFmpeg / VLC / DAW integrations).
 *
 * Copyright (c) 2026 Under Pressure contributors. Apache-2.0.
 *
 * The v0.1 ABI (underpressure.h) is path based and can only decode a whole file to a WAV file.
 * Media frameworks need (1) caller-supplied I/O, (2) per-segment decode and (3) a decoder that is fed
 * demuxed packets.  Everything below is additive: no v0.1 symbol changes.
 *
 * libunderpressure >= v1.1-tuning (6a3f156+) implements all of these natively and declares them in
 * underpressure.h (UPA_STREAMING_ABI); this header then adds only the documentation below (and the legacy shim switch).
 * Legacy: against an old v0.1 library, integrations/ffmpeg/compat/upa_ext_shim.c provides (1) and (2) through a
 * temporary WAV (testing only) and stubs (3); define UPA_EXT_SHIM for that build only.
 */
#ifndef UNDERPRESSURE_EXT_H
#define UNDERPRESSURE_EXT_H

#include <stddef.h>
#include <stdint.h>
#include "underpressure.h"

#ifdef __cplusplus
extern "C" {
#endif

#ifndef UPA_STREAMING_ABI   /* old v0.1 underpressure.h: declare the v0.2 additions here */
#define UPA_EXT_API_VERSION 1

/* ---- 1. Caller-supplied I/O (AVIOContext, VLC stream_t, HTTP range reader, in-memory buffer) ---- */
typedef struct UpaIO {
    void       *opaque;
    uint64_t    size;       /* total .upa size in bytes */
    /* Read exactly len bytes at absolute offset off.  Return 0 on success, non-zero on error / EOF. */
    int32_t   (*read_at)(void *opaque, uint64_t off, void *buf, size_t len);
    /* Optional hint: a local filesystem path of the same bytes (may be NULL).  Implementations may open it directly. */
    const char *path;
} UpaIO;

/* Like upa_open() but reads only through io->read_at.  io is copied; opaque must outlive the reader. */
UpaReader *upa_open_io(const UpaIO *io);

/* ---- 2. Segment-level decode on an open reader ---- */
/* Number of 1-segment units (header.nseg) and samples per channel in every segment except possibly the last. */
uint32_t upa_segment_count(const UpaReader *r);
uint32_t upa_segment_samples(const UpaReader *r);

/*
 * Decode ONE segment.  channels[i] = -1 selects the Level 1 stereo root (emits 2 output channels: L then R),
 * otherwise the master channel index.  Output is interleaved, packed little-endian exactly as in a WAV data chunk:
 * 3 bytes/sample for UPA_FORMAT_INT24, 4 bytes (IEEE float32) for UPA_FORMAT_FLOAT32.
 * out_cap is in bytes; *out_samples receives samples per channel actually written.  Returns 0 on success.
 * Only the needed branch byte ranges of that segment are read through the reader's I/O.  Segments are independent,
 * so seeking is just choosing seg.  Thread-safety: one reader per thread.
 */
int32_t upa_decode_segment(UpaReader *r, uint32_t seg, const int32_t *channels, uint32_t n,
                           uint8_t *out, size_t out_cap, uint64_t *out_samples);

/* ---- 3. Packet decoder (demuxed-packet -> PCM; used by libavcodec/libunderpressuredec.c) ---- */
typedef struct UpaDecoder UpaDecoder;

/* header = the .upa file header exactly as stored (bytes [0, header_len) , i.e. what the FFmpeg demuxer puts in extradata). */
UpaDecoder *upa_dec_open(const uint8_t *header, size_t header_len);
void        upa_dec_close(UpaDecoder *d);
uint32_t    upa_dec_sample_rate(const UpaDecoder *d);
uint32_t    upa_dec_format(const UpaDecoder *d);   /* UPA_FORMAT_INT24 / UPA_FORMAT_FLOAT32 */

/*
 * Packet layout "UPK1" (all little endian) - one packet per 1-s segment, built by the demuxer, decoded here:
 *   u8  version (=1)      u8 flags (=0)        u16 nsel
 *   u32 segment_index     u32 samples_in_segment
 *   i16 sel[nsel]         (-1 = Level 1 stereo root, else master channel index)
 *   u16 nbr
 *   nbr * { u16 branch_index; u32 length; u32 checksum; u8 data[length] }
 * The decoder verifies the checksums and the same predictor chain as upa_decode_segment().
 * Returns the number of output channels via *out_channels.
 */
int32_t upa_dec_packet_info(const UpaDecoder *d, const uint8_t *pkt, size_t pkt_len,
                            uint32_t *out_samples, uint32_t *out_channels);
/* Output: interleaved 32-bit words, FFmpeg convention - INT24 is MSB-aligned int32 (sample << 8), FLOAT32 is float. */
int32_t upa_dec_decode(UpaDecoder *d, const uint8_t *pkt, size_t pkt_len, void *out, size_t out_cap_bytes);

#endif /* !UPA_STREAMING_ABI */

#ifdef UPA_EXT_SHIM
/* Transitional bridge: the shim keeps per-reader state that upa_close() of the v0.1 library cannot free. */
void upa_shim_close(UpaReader *r);
#ifndef UPA_EXT_SHIM_IMPL
#define upa_close upa_shim_close
#endif
#endif

#ifdef __cplusplus
}
#endif
#endif /* UNDERPRESSURE_EXT_H */
