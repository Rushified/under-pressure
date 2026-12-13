/*
 * upa_daw_engine - real-time-safe Under Pressure (.upa) playback & monitoring engine shared by the
 * CLAP, VST3 and Audio Unit wrappers.  Plain C11 + pthreads, Apache-2.0.
 *
 * Threads
 *   main/UI thread : upa_daw_create / load / prepare / wait_ready / unload / destroy (may allocate, may block)
 *   reader thread  : owned by the engine; decodes 1-second segments with libunderpressure_sdk (only the selected
 *                    branch bytes) into a lock-free SPSC ring
 *   audio thread   : upa_daw_process / seek / set_mode / set_gain_db / sync_transport / objects_at / position
 *                    -> wait-free: no locks, no heap allocation, no syscalls, no I/O.
 *
 * Tree-level stepped starts (v1.2.1, default ON): when playback starts, seeks or switches into the full bed (ALL) mode,
 * the reader first decodes ONLY the Level 1 stereo root of the target segment and publishes it at once (out 0/1, native
 * sample rate, no resampling), then decodes the full Level 2 selection (multi-threaded, reusing the decoded root) and
 * crossfades root -> bed over UPA_DAW_XFADE_MS with an equal-power curve; later segments stream the full bed directly.
 * All of this runs on the reader thread: the audio thread is unchanged (wait-free, zero allocations).
 * upa_daw_set_stepped_start(e, 0) gives strict full-branch, bit-exact output from the first sample (offline / tests).
 *
 * Seeking is sample-accurate: a seek picks segment = sample / segment_samples and offset = sample % segment_samples;
 * while the reader services it the engine emits silence but keeps host time running, then drops exactly the frames
 * the host has moved past, so playback re-locks to the host timeline sample-for-sample.
 */
#ifndef UPA_DAW_ENGINE_H
#define UPA_DAW_ENGINE_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define UPA_DAW_MAX_OUT 16      /* bed channels exposed to hosts */
#define UPA_DAW_MAX_OBJECTS 16  /* Level 3 objects exposed as parameters/state */
#define UPA_DAW_XFADE_MS 15     /* stepped-start root -> full bed crossfade */

typedef enum { UPA_MON_ROOT = 0, /* Level 1 stereo root (out 0/1) */ UPA_MON_ALL = 1 /* full multichannel bed */ } UpaMonitorMode;

typedef struct UpaDawObject { int32_t channel; float azimuth_deg, elevation_deg, distance_m, gain; } UpaDawObject;

typedef struct UpaDawStats {
    uint64_t underruns, seeks, segments_decoded, bytes_read, pending_seek_blocks;
    double max_segment_decode_ms, last_seek_service_ms;
    /* v1.2.1 stepped starts: reader-side time from the last start/seek request to the first frames published
       (time-to-first-audio) and to the full Level 2 promotion; promotions = completed root -> full crossfades. */
    double last_first_audio_ms, last_promote_ms; uint64_t promotions;
} UpaDawStats;

typedef struct UpaDawEngine UpaDawEngine;

/* ---- main thread ---- */
UpaDawEngine *upa_daw_create(void);
void upa_daw_destroy(UpaDawEngine *e);
/* Open a .upa, parse Level 3 spatial metadata, allocate all buffers and start the reader thread (position 0). */
int upa_daw_load(UpaDawEngine *e, const char *path, UpaMonitorMode mode);
void upa_daw_unload(UpaDawEngine *e);
/* Allocate the audio-thread scratch for blocks of up to max_frames (call before processing, e.g. from activate). */
int upa_daw_prepare(UpaDawEngine *e, uint32_t max_frames);
/* Block until the pending seek is serviced and min_frames are buffered (or EOF). 0 = ready, -1 = timeout. */
int upa_daw_wait_ready(UpaDawEngine *e, uint32_t min_frames, uint32_t timeout_ms);
const char *upa_daw_last_error(const UpaDawEngine *e);
int upa_daw_loaded(const UpaDawEngine *e);
const char *upa_daw_path(const UpaDawEngine *e);
uint32_t upa_daw_sample_rate(const UpaDawEngine *e);
uint32_t upa_daw_file_channels(const UpaDawEngine *e);
uint32_t upa_daw_bed_channels(const UpaDawEngine *e);     /* min(file channels, UPA_DAW_MAX_OUT), at least 2 */
uint64_t upa_daw_total_samples(const UpaDawEngine *e);
uint32_t upa_daw_segment_samples(const UpaDawEngine *e);
int upa_daw_object_count(const UpaDawEngine *e);
const char *upa_daw_object_name(const UpaDawEngine *e, int i);
void upa_daw_stats(const UpaDawEngine *e, UpaDawStats *out);

/* ---- audio thread (wait-free) ---- */
/* Renders frames into out[0..nch) (planar).  ROOT mode fills out[0], out[1] with the Level 1 root; ALL mode fills
 * out[c] with master channel c.  Unused channels are zeroed.  playing = 0 outputs silence without advancing.
 * Returns the number of frames that came from the file. */
uint32_t upa_daw_process(UpaDawEngine *e, float *const *out, uint32_t nch, uint32_t frames, int playing);
void upa_daw_seek(UpaDawEngine *e, uint64_t sample);
void upa_daw_set_mode(UpaDawEngine *e, UpaMonitorMode mode);
UpaMonitorMode upa_daw_mode(const UpaDawEngine *e);
/* Stepped starts on/off (default 1). Any thread; applies from the next start / seek / mode switch. */
void upa_daw_set_stepped_start(UpaDawEngine *e, int on);
int upa_daw_stepped_start(const UpaDawEngine *e);
void upa_daw_set_gain_db(UpaDawEngine *e, float db);   /* ramped per block; 0 dB is bit-transparent */
/* Host transport follow: seeks when the host position (in file samples) jumps away from the engine's. */
void upa_daw_sync_transport(UpaDawEngine *e, int playing, uint64_t host_sample);
uint64_t upa_daw_position(const UpaDawEngine *e);
int upa_daw_seek_pending(const UpaDawEngine *e);
/* Level 3 object positions at a time in seconds (from the pre-parsed spatial leaves). Returns count written. */
int upa_daw_objects_at(const UpaDawEngine *e, double seconds, UpaDawObject *out, int max);

#ifdef __cplusplus
}
#endif
#endif
