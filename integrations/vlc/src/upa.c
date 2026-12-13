/*****************************************************************************
 * upa.c : Under Pressure (.upa) lossless tree-audio demuxer for VLC 3.0.x
 *****************************************************************************
 * Copyright (C) 2026 Under Pressure contributors
 *
 * This program is free software; you can redistribute it and/or modify it
 * under the terms of the GNU Lesser General Public License as published by
 * the Free Software Foundation; either version 2.1 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful, but
 * WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU Lesser
 * General Public License for more details.
 *****************************************************************************
 * A .upa file is a tree: a Level 1 stereo root, Level 2 per-channel branches
 * and Level 3 spatial leaves, stored per ~1-second segment behind a
 * front-loaded byte-offset index.  This demuxer:
 *   - probes the "UPA1" magic (container version 1) and validates the header,
 *   - opens the file through libunderpressure (caller-supplied I/O on top of
 *     the VLC stream_t, or the local path when there is one),
 *   - decodes one segment at a time with upa_decode_segment() and sends it
 *     as raw PCM (s24l or f32l) to VLC's "araw" decoder,
 *   - seeks by jumping straight to the segment that holds the target sample
 *     (segments are independently decodable), then trims to the exact sample,
 *   - --upa-mode=all|root|auto and --upa-channels=<list> pick what is decoded:
 *     the full multichannel bed or just the Level 1 stereo root.
 *****************************************************************************/

#ifdef HAVE_CONFIG_H
# include "config.h"
#endif

#include <inttypes.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>

#include <vlc_common.h>
#include <vlc_plugin.h>
#include <vlc_demux.h>
#include <vlc_meta.h>
#include <vlc_aout.h>

#include "underpressure_ext.h"

/* Out-of-tree builds do not get VLC's gettext helpers (vlc_common.h only
 * defines them when building VLC itself). */
#ifndef N_
# define N_(str) (str)
#endif
#ifndef _
# define _(str) (str)
#endif

/*****************************************************************************
 * Module descriptor
 *****************************************************************************/
static int  Open (vlc_object_t *);
static void Close(vlc_object_t *);

#define MODE_TEXT N_("Decode selection")
#define MODE_LONGTEXT N_( \
    "all: every discrete channel of the multichannel/3D bed (Level 2). " \
    "root: only the Level 1 stereo root (reads ~20% of the file). " \
    "auto: all when VLC's audio output can render the channel count " \
    "(<= 9 channels in VLC 3), otherwise the stereo root.")
#define CHANNELS_TEXT N_("Channel list")
#define CHANNELS_LONGTEXT N_( \
    "Comma separated list overriding --upa-mode: channel indices (0-based), " \
    "ranges (4-7), 'root' for the Level 1 stereo root, or a preset name " \
    "stored in the file (e.g. 'bed', 'objects', 'mains'). Example: 0,1,4-7")

static const char *const ppsz_modes[] = { "all", "root", "auto" };
static const char *const ppsz_modes_text[] = {
    N_("All channels (Level 2 bed)"), N_("Level 1 stereo root"), N_("Automatic") };

vlc_module_begin ()
    set_shortname("Under Pressure")
    set_description(N_("Under Pressure (.upa) lossless tree audio demuxer"))
    set_category(CAT_INPUT)
    set_subcategory(SUBCAT_INPUT_DEMUX)
    set_capability("demux", 155)
    set_callbacks(Open, Close)
    add_shortcut("upa", "underpressure")
    add_string("upa-mode", "all", MODE_TEXT, MODE_LONGTEXT, false)
        change_string_list(ppsz_modes, ppsz_modes_text)
    add_string("upa-channels", "", CHANNELS_TEXT, CHANNELS_LONGTEXT, false)
vlc_module_end ()

/*****************************************************************************
 * Local definitions
 *****************************************************************************/
#define UPA_MAX_HEADER   (1u << 24)
#define UPA_MAX_BRANCHES 8192
#define UPA_MAX_CHANNELS 4096
#define UPA_MAX_SPATIAL_META (64u * 1024)
#define UPA_BR_ROOT     0
#define UPA_BR_CHANNEL  1
#define UPA_BR_SPATIAL  2

/* libunderpressure readers are not shared across threads, but the v0.1
 * compatibility bridge keeps a process-global list: serialise library calls. */
static vlc_mutex_t upa_lock = VLC_STATIC_MUTEX;

typedef struct
{
    char      name[256];
    unsigned  nb;
    uint16_t *ch;          /* 0xFFFF = Level 1 stereo root */
} upa_preset_t;

typedef struct
{
    /* parsed header */
    uint32_t  rate, frame_size, frames_per_seg, nseg, nb_branches;
    uint16_t  channels, root_a, root_b;
    uint8_t   format, profile, root_mode, root_pred;
    uint64_t  total;
    uint64_t  spatial_off, spatial_len;
    unsigned  nb_spatial, nb_chan_branches, nb_presets;
    upa_preset_t *presets;
} upa_header_t;

struct demux_sys_t
{
    upa_header_t h;

    UpaReader   *reader;
    UpaIO        io;
    stream_t    *s;

    int32_t     *sel;
    unsigned     nb_sel;
    unsigned     nb_out;        /* output channels */
    unsigned     bps;           /* bytes per sample: 3 (s24l) or 4 (f32l) */
    uint32_t     seg_samples;   /* nominal samples per segment */
    uint32_t     chunk;         /* samples per block sent to the ES */

    uint8_t     *seg_buf;
    size_t       seg_cap;
    uint32_t     cur_seg;       /* segment held in seg_buf, UINT32_MAX = none */
    uint64_t     cur_n;         /* samples per channel in seg_buf */

    uint64_t     pos;           /* next sample to send */
    bool         discontinuity;

    es_out_id_t *es;
    vlc_meta_t  *meta;
};

static int Demux  (demux_t *);
static int Control(demux_t *, int, va_list);

/*****************************************************************************
 * Helpers
 *****************************************************************************/
static mtime_t SampleToTime(const demux_sys_t *sys, uint64_t n)
{
    return (mtime_t)(n / sys->h.rate * CLOCK_FREQ
                   + (n % sys->h.rate) * CLOCK_FREQ / sys->h.rate);
}

static uint64_t TimeToSample(const demux_sys_t *sys, mtime_t t)
{
    if (t <= 0)
        return 0;
    uint64_t u = (uint64_t)t;
    uint64_t n = u / CLOCK_FREQ * sys->h.rate
               + (u % CLOCK_FREQ) * sys->h.rate / CLOCK_FREQ;
    return n > sys->h.total ? sys->h.total : n;
}

/* Bounds-checked little-endian cursor over the header copy. */
typedef struct { const uint8_t *p, *end; bool err; } cursor_t;
static bool Need(cursor_t *c, size_t n)
{
    if (c->err || (size_t)(c->end - c->p) < n) { c->err = true; return false; }
    return true;
}
static uint8_t  U8 (cursor_t *c) { if (!Need(c, 1)) return 0; return *c->p++; }
static uint16_t U16(cursor_t *c) { if (!Need(c, 2)) return 0; uint16_t v = GetWLE(c->p); c->p += 2; return v; }
static uint32_t U32(cursor_t *c) { if (!Need(c, 4)) return 0; uint32_t v = GetDWLE(c->p); c->p += 4; return v; }
static uint64_t U64(cursor_t *c) { if (!Need(c, 8)) return 0; uint64_t v = GetQWLE(c->p); c->p += 8; return v; }
static void Skip(cursor_t *c, size_t n) { if (Need(c, n)) c->p += n; }

static void HeaderClean(upa_header_t *h)
{
    for (unsigned i = 0; h->presets && i < h->nb_presets; i++)
        free(h->presets[i].ch);
    free(h->presets);
    h->presets = NULL;
}

static int ParseHeader(upa_header_t *h, const uint8_t *buf, size_t len)
{
    cursor_t c = { buf + 12, buf + len, false };

    h->rate           = U32(&c);
    h->format         = U8(&c);
    h->profile        = U8(&c);
    h->channels       = U16(&c);
    h->frame_size     = U32(&c);
    h->frames_per_seg = U32(&c);
    h->total          = U64(&c);
    h->nseg           = U32(&c);
    h->root_mode      = U8(&c);
    h->root_a         = U16(&c);
    h->root_b         = U16(&c);
    h->root_pred      = U8(&c);
    h->nb_branches    = U32(&c);
    if (c.err || !h->rate || !h->frame_size || h->frame_size > (1u << 20)
     || !h->frames_per_seg || h->frames_per_seg > (1u << 16)
     || !h->channels || h->channels > UPA_MAX_CHANNELS
     || !h->nb_branches || h->nb_branches > UPA_MAX_BRANCHES
     || (h->format != UPA_FORMAT_INT24 && h->format != UPA_FORMAT_FLOAT32 && h->format != 3 /* v1.2 16-bit, delivered as 24-bit */)
     || h->total > (UINT64_C(1) << 40))
        return VLC_EGENERIC;

    uint64_t seg = (uint64_t)h->frame_size * h->frames_per_seg;
    if (seg > UINT32_MAX || (h->total + seg - 1) / seg != h->nseg)
        return VLC_EGENERIC;

    for (uint32_t i = 0; i < h->nb_branches; i++)
    {
        uint8_t kind = U8(&c);
        U8(&c);                             /* level */
        uint16_t ch = U16(&c);
        U16(&c);                            /* parent */
        Skip(&c, U8(&c));                   /* name */
        if (c.err || kind > UPA_BR_SPATIAL || (i == 0) != (kind == UPA_BR_ROOT)
         || (kind != UPA_BR_ROOT && ch >= h->channels))
            return VLC_EGENERIC;
        if (kind == UPA_BR_SPATIAL)
            h->nb_spatial++;
        else if (kind == UPA_BR_CHANNEL)
            h->nb_chan_branches++;
    }

    h->nb_presets = U16(&c);
    if (c.err)
        return VLC_EGENERIC;
    if (h->nb_presets)
    {
        h->presets = calloc(h->nb_presets, sizeof(*h->presets));
        if (!h->presets)
            return VLC_ENOMEM;
    }
    for (unsigned i = 0; i < h->nb_presets; i++)
    {
        upa_preset_t *p = &h->presets[i];
        uint8_t n = U8(&c);
        if (!Need(&c, n))
            return VLC_EGENERIC;
        memcpy(p->name, c.p, n);
        p->name[n] = '\0';
        c.p += n;
        p->nb = U16(&c);
        if (!Need(&c, 2 * (size_t)p->nb))
            return VLC_EGENERIC;
        p->ch = malloc((p->nb ? p->nb : 1) * sizeof(*p->ch));
        if (!p->ch)
            return VLC_ENOMEM;
        for (unsigned k = 0; k < p->nb; k++)
            p->ch[k] = U16(&c);
    }
    h->spatial_off = U64(&c);
    h->spatial_len = U64(&c);
    return c.err ? VLC_EGENERIC : VLC_SUCCESS;
}

static int SelPush(demux_sys_t *sys, int32_t v)
{
    if (sys->nb_sel >= INPUT_CHAN_MAX)
        return VLC_EGENERIC;
    int32_t *n = realloc(sys->sel, (sys->nb_sel + 1) * sizeof(*n));
    if (!n)
        return VLC_ENOMEM;
    sys->sel = n;
    sys->sel[sys->nb_sel++] = v;
    return VLC_SUCCESS;
}

/* "0,1,4-7,root,bed" -> sys->sel */
static int ParseChannels(demux_t *demux, demux_sys_t *sys, const char *spec)
{
    char *dup = strdup(spec), *save = NULL;
    int ret = VLC_SUCCESS;
    if (!dup)
        return VLC_ENOMEM;

    for (char *tok = strtok_r(dup, ", ", &save); tok && ret == VLC_SUCCESS;
         tok = strtok_r(NULL, ", ", &save))
    {
        char *end;
        if (!strcasecmp(tok, "root") || !strcasecmp(tok, "stereo-root")
         || !strcasecmp(tok, "stereo_root"))
        {
            ret = SelPush(sys, -1);
            continue;
        }
        long a = strtol(tok, &end, 10);
        if (end != tok)
        {
            long b = a;
            if (*end == '-')
            {
                const char *s2 = end + 1;
                b = strtol(s2, &end, 10);
                if (end == s2)
                    b = -1;
            }
            if (*end != '\0' || a < 0 || b < a || b >= sys->h.channels)
            {
                msg_Err(demux, "invalid channel or range '%s' (file has %u channels)",
                        tok, sys->h.channels);
                ret = VLC_EGENERIC;
                break;
            }
            for (long v = a; v <= b && ret == VLC_SUCCESS; v++)
                ret = SelPush(sys, (int32_t)v);
            continue;
        }
        const upa_preset_t *p = NULL;
        for (unsigned i = 0; i < sys->h.nb_presets; i++)
            if (!strcasecmp(sys->h.presets[i].name, tok))
                p = &sys->h.presets[i];
        if (!p)
        {
            msg_Err(demux, "unknown channel token / preset '%s'", tok);
            ret = VLC_EGENERIC;
            break;
        }
        for (unsigned k = 0; k < p->nb && ret == VLC_SUCCESS; k++)
            ret = SelPush(sys, p->ch[k] == 0xFFFF ? -1 : (int32_t)p->ch[k]);
    }
    free(dup);
    if (ret == VLC_SUCCESS && sys->nb_sel == 0)
        ret = VLC_EGENERIC;
    return ret;
}

static int SetupSelection(demux_t *demux, demux_sys_t *sys)
{
    char *spec = var_InheritString(demux, "upa-channels");
    int ret;

    if (spec && *spec)
    {
        ret = ParseChannels(demux, sys, spec);
        free(spec);
        if (ret != VLC_SUCCESS)
            return ret;
    }
    else
    {
        free(spec);
        char *mode = var_InheritString(demux, "upa-mode");
        bool root = false;
        if (mode && !strcmp(mode, "root"))
            root = true;
        else if (mode && !strcmp(mode, "auto"))
            root = sys->h.channels > AOUT_CHAN_MAX;
        else if (mode && *mode && strcmp(mode, "all"))
            msg_Warn(demux, "unknown --upa-mode '%s', using 'all'", mode);
        free(mode);

        if (root)
            ret = SelPush(sys, -1);
        else
        {
            ret = VLC_SUCCESS;
            for (unsigned c = 0; c < sys->h.channels && ret == VLC_SUCCESS; c++)
                ret = SelPush(sys, (int32_t)c);
        }
        if (ret != VLC_SUCCESS)
        {
            msg_Err(demux, "cannot select %u channels (VLC limit %d)",
                    sys->h.channels, INPUT_CHAN_MAX);
            return ret;
        }
    }

    sys->nb_out = 0;
    for (unsigned i = 0; i < sys->nb_sel; i++)
        sys->nb_out += sys->sel[i] < 0 ? 2 : 1;
    if (sys->nb_out > INPUT_CHAN_MAX)
    {
        msg_Err(demux, "%u output channels exceed VLC's limit of %d",
                sys->nb_out, INPUT_CHAN_MAX);
        return VLC_EGENERIC;
    }
    return VLC_SUCCESS;
}

/* UpaIO on top of the VLC byte stream */
static int32_t ReadAt(void *opaque, uint64_t off, void *buf, size_t len)
{
    stream_t *s = opaque;
    if (vlc_stream_Seek(s, off))
        return -1;
    return vlc_stream_Read(s, buf, len) == (ssize_t)len ? 0 : -1;
}

static void AddExtra(vlc_meta_t *meta, const char *key, const char *fmt, ...)
{
    char *val;
    va_list ap;
    va_start(ap, fmt);
    int n = vasprintf(&val, fmt, ap);
    va_end(ap);
    if (n >= 0)
    {
        vlc_meta_AddExtra(meta, key, val);
        free(val);
    }
}

static const uint32_t upa_chan_maps[AOUT_CHAN_MAX + 1] = {
    0, AOUT_CHAN_CENTER, AOUT_CHANS_2_0, AOUT_CHANS_3_0, AOUT_CHANS_4_0,
    AOUT_CHANS_5_0, AOUT_CHANS_5_1, AOUT_CHANS_7_0, AOUT_CHANS_7_1,
    AOUT_CHANS_8_1,
};

/*****************************************************************************
 * Open
 *****************************************************************************/
static int Open(vlc_object_t *obj)
{
    demux_t *demux = (demux_t *)obj;
    const uint8_t *peek;

    /* Probe: "UPA1", u16 container version 1, u32 header length */
    if (vlc_stream_Peek(demux->s, &peek, 12) < 12)
        return VLC_EGENERIC;
    if (memcmp(peek, "UPA1", 4) || GetWLE(peek + 4) != 1)
    {
        if (demux->obj.force || demux_IsPathExtension(demux, ".upa"))
            msg_Warn(demux, ".upa extension or forced, but no UPA1 v1 magic");
        return VLC_EGENERIC;
    }
    uint32_t hlen = GetDWLE(peek + 8);
    if (hlen < 12 || hlen > UPA_MAX_HEADER)
        return VLC_EGENERIC;

    demux_sys_t *sys = calloc(1, sizeof(*sys));
    if (!sys)
        return VLC_ENOMEM;
    sys->cur_seg = UINT32_MAX;
    sys->s = demux->s;
    demux->p_sys = sys;

    if (vlc_stream_Peek(demux->s, &peek, hlen) < (ssize_t)hlen
     || ParseHeader(&sys->h, peek, hlen) != VLC_SUCCESS)
    {
        msg_Err(demux, "invalid or truncated .upa header");
        goto error;
    }
    const upa_header_t *h = &sys->h;

    if (SetupSelection(demux, sys) != VLC_SUCCESS)
        goto error;

    /* Open through libunderpressure */
    uint64_t size = 0;
    if (vlc_stream_GetSize(demux->s, &size) || size < hlen)
    {
        msg_Err(demux, "the stream size is unknown (non-seekable input)");
        goto error;
    }
    bool can_seek = false;
    vlc_stream_Control(demux->s, STREAM_CAN_SEEK, &can_seek);
    if (!can_seek)
    {
        msg_Err(demux, ".upa needs a seekable input (byte-range access)");
        goto error;
    }
    sys->io.opaque  = demux->s;
    sys->io.size    = size;
    sys->io.read_at = ReadAt;
    sys->io.path    = demux->s->psz_filepath;   /* may be NULL */

    vlc_mutex_lock(&upa_lock);
    sys->reader = upa_open_io(&sys->io);
    uint32_t nseg = sys->reader ? upa_segment_count(sys->reader) : 0;
    sys->seg_samples = sys->reader ? upa_segment_samples(sys->reader) : 0;
    const char *err = sys->reader ? NULL : upa_last_error();
    if (sys->reader && (upa_sample_rate(sys->reader) != h->rate
                     || upa_total_samples(sys->reader) != h->total
                     || upa_channels(sys->reader) != h->channels))
        err = "header mismatch between libunderpressure and demuxer";
    vlc_mutex_unlock(&upa_lock);
    if (!sys->reader || err)
    {
        msg_Err(demux, "libunderpressure cannot open the file: %s",
                err ? err : "unknown error");
        goto error;
    }
#ifdef UPA_STREAMING_ABI
    msg_Dbg(demux, "opened through stream_t: %" PRIu64 " header+index bytes read of %" PRIu64,
            upa_bytes_read(sys->reader), size);
#endif
    if (nseg != h->nseg || sys->seg_samples != h->frame_size * h->frames_per_seg)
    {
        msg_Err(demux, "segment layout mismatch");
        goto error;
    }

    sys->bps = h->format == UPA_FORMAT_FLOAT32 ? 4 : 3;
    sys->seg_cap = (size_t)sys->seg_samples * sys->nb_out * sys->bps;
    sys->seg_buf = malloc(sys->seg_cap);
    if (!sys->seg_buf)
        goto error;
    /* ~40 ms blocks: smooth playback and fine-grained PCR */
    sys->chunk = h->rate / 25 ? h->rate / 25 : 1;

    /* ES */
    es_format_t fmt;
    es_format_Init(&fmt, AUDIO_ES, h->format == UPA_FORMAT_FLOAT32
                                   ? VLC_CODEC_F32L : VLC_CODEC_S24L);
    fmt.audio.i_rate          = h->rate;
    fmt.audio.i_channels      = sys->nb_out;
    fmt.audio.i_bitspersample = sys->bps * 8;
    fmt.audio.i_blockalign    = sys->nb_out * sys->bps;
    fmt.audio.i_physical_channels =
        sys->nb_out <= AOUT_CHAN_MAX ? upa_chan_maps[sys->nb_out] : 0;
    fmt.i_bitrate = h->rate * sys->nb_out * sys->bps * 8;
    /* Every block is a complete run of PCM frames with exact pts/length: no
     * packetizer is needed (the "copy" packetizer would hold back the last
     * block when streaming out). */
    fmt.b_packetized = true;
    bool root_only = sys->nb_sel == 1 && sys->sel[0] < 0;
    if (asprintf(&fmt.psz_description, "Under Pressure %s",
                 root_only ? "Level 1 stereo root" : "multichannel bed") < 0)
        fmt.psz_description = NULL;
    sys->es = es_out_Add(demux->out, &fmt);
    es_format_Clean(&fmt);
    if (!sys->es)
        goto error;

    /* Metadata */
    sys->meta = vlc_meta_New();
    if (sys->meta)
    {
        AddExtra(sys->meta, "UPA_SAMPLE_RATE", "%u", h->rate);
        AddExtra(sys->meta, "UPA_FORMAT", "%s",
                 h->format == UPA_FORMAT_FLOAT32 ? "float32" : "int24");
        AddExtra(sys->meta, "UPA_BIT_DEPTH", "%u",
                 h->format == UPA_FORMAT_FLOAT32 ? 32u : 24u);
        AddExtra(sys->meta, "UPA_CHANNELS", "%u", (unsigned)h->channels);
        AddExtra(sys->meta, "UPA_OUTPUT_CHANNELS", "%u", sys->nb_out);
        AddExtra(sys->meta, "UPA_MODE", "%s", root_only ? "root" : "all");
        AddExtra(sys->meta, "UPA_ROOT", "%s",
                 h->root_mode == 1 ? "master pair" : "stereo downmix");
        AddExtra(sys->meta, "UPA_SEGMENTS", "%u", h->nseg);
        AddExtra(sys->meta, "UPA_SEGMENT_SAMPLES", "%u", sys->seg_samples);
        AddExtra(sys->meta, "UPA_TOTAL_SAMPLES", "%"PRIu64, h->total);
        AddExtra(sys->meta, "UPA_BRANCHES", "%u", h->nb_branches);
        AddExtra(sys->meta, "UPA_SPATIAL_OBJECTS", "%u", h->nb_spatial);
        AddExtra(sys->meta, "UPA_LIBRARY", "%s", upa_version());
        for (unsigned i = 0; i < h->nb_presets; i++)
        {
            char key[300];
            snprintf(key, sizeof(key), "UPA_PRESET_%s", h->presets[i].name);
            if (h->presets[i].nb == 1 && h->presets[i].ch[0] == 0xFFFF)
                vlc_meta_AddExtra(sys->meta, key, "root");
            else
                AddExtra(sys->meta, key, "%u channels", h->presets[i].nb);
        }
        /* Level 3 spatial model (static part): u8 version, u8 exact_text,
         * u64 metadata rate, u32 template length, JSON template (numeric
         * series stripped; the series themselves live in the per-segment
         * Level 3 leaves), u32 series count, series descriptors. */
        if (h->spatial_len && h->spatial_len <= UPA_MAX_SPATIAL_META
         && h->spatial_off + h->spatial_len <= size)
        {
            uint8_t *sp = malloc(h->spatial_len);
            if (sp && !ReadAt(demux->s, h->spatial_off, sp, h->spatial_len))
            {
                cursor_t c = { sp, sp + h->spatial_len, false };
                uint8_t ver = U8(&c);
                U8(&c);
                uint64_t md_rate = U64(&c);
                uint32_t tlen = U32(&c);
                if (ver == 1 && Need(&c, tlen))
                {
                    char *tpl = strndup((const char *)c.p, tlen);
                    c.p += tlen;
                    uint32_t nser = U32(&c);
                    uint32_t objs = 0, last = UINT32_MAX;
                    for (uint32_t i = 0; i < nser && !c.err; i++)
                    {
                        uint32_t o = U32(&c);
                        Skip(&c, 2 + 1 + 1 + 4);
                        Skip(&c, U16(&c));
                        if (o != last) { objs++; last = o; }
                    }
                    if (!c.err)
                    {
                        AddExtra(sys->meta, "UPA_SPATIAL_METADATA_RATE", "%"PRIu64, md_rate);
                        AddExtra(sys->meta, "UPA_SPATIAL_SERIES", "%u", nser);
                        AddExtra(sys->meta, "UPA_SPATIAL_SERIES_OBJECTS", "%u", objs);
                        if (tpl)
                            vlc_meta_AddExtra(sys->meta, "UPA_SPATIAL_TEMPLATE", tpl);
                    }
                    free(tpl);
                }
            }
            free(sp);
        }
    }

    msg_Info(demux, "Under Pressure: %u Hz, %s, %u channels (%u branches, "
             "%u spatial objects), %"PRIu64" samples in %u segments of %u; "
             "decoding %u output channels (%s)",
             h->rate, h->format == UPA_FORMAT_FLOAT32 ? "float32" : "int24",
             (unsigned)h->channels, h->nb_branches, h->nb_spatial, h->total,
             h->nseg, sys->seg_samples, sys->nb_out,
             root_only ? "Level 1 stereo root" : "selected channels");

    demux->pf_demux   = Demux;
    demux->pf_control = Control;
    return VLC_SUCCESS;

error:
    Close(obj);
    return VLC_EGENERIC;
}

/*****************************************************************************
 * Close
 *****************************************************************************/
static void Close(vlc_object_t *obj)
{
    demux_t *demux = (demux_t *)obj;
    demux_sys_t *sys = demux->p_sys;

    if (sys->reader)
    {
        vlc_mutex_lock(&upa_lock);
        upa_close(sys->reader);
        vlc_mutex_unlock(&upa_lock);
    }
    if (sys->meta)
        vlc_meta_Delete(sys->meta);
    HeaderClean(&sys->h);
    free(sys->seg_buf);
    free(sys->sel);
    free(sys);
}

/*****************************************************************************
 * Demux: send one ~40 ms block
 *****************************************************************************/
static int Demux(demux_t *demux)
{
    demux_sys_t *sys = demux->p_sys;

    if (sys->pos >= sys->h.total)
        return VLC_DEMUXER_EOF;

    uint32_t seg = (uint32_t)(sys->pos / sys->seg_samples);
    if (seg != sys->cur_seg)
    {
        uint64_t n = 0;
        vlc_mutex_lock(&upa_lock);
        int32_t r = upa_decode_segment(sys->reader, seg, sys->sel, sys->nb_sel,
                                       sys->seg_buf, sys->seg_cap, &n);
        const char *err = r ? upa_last_error() : NULL;
        vlc_mutex_unlock(&upa_lock);
        if (r || n == 0)
        {
            msg_Err(demux, "segment %u decode failed: %s", seg,
                    err && *err ? err : "no samples");
            return VLC_DEMUXER_EGENERIC;
        }
        sys->cur_seg = seg;
        sys->cur_n = n;
#ifdef UPA_STREAMING_ABI
        msg_Dbg(demux, "segment %u decoded natively: %" PRIu64 " bytes read from the .upa so far (of %" PRIu64 ")",
                seg, upa_bytes_read(sys->reader), sys->io.size);
#endif
    }

    uint64_t off = sys->pos - (uint64_t)seg * sys->seg_samples;
    if (off >= sys->cur_n)
        return VLC_DEMUXER_EOF;
    uint64_t n = sys->cur_n - off;
    if (n > sys->chunk)
        n = sys->chunk;

    size_t frame = (size_t)sys->nb_out * sys->bps;
    block_t *b = block_Alloc(n * frame);
    if (!b)
        return VLC_DEMUXER_EGENERIC;
    memcpy(b->p_buffer, sys->seg_buf + off * frame, n * frame);
    b->i_dts = b->i_pts = VLC_TS_0 + SampleToTime(sys, sys->pos);
    b->i_length = SampleToTime(sys, sys->pos + n) - SampleToTime(sys, sys->pos);
    b->i_nb_samples = (unsigned)n;
    if (sys->discontinuity)
    {
        b->i_flags |= BLOCK_FLAG_DISCONTINUITY;
        sys->discontinuity = false;
    }

    es_out_SetPCR(demux->out, b->i_pts);
    es_out_Send(demux->out, sys->es, b);
    sys->pos += n;
    return VLC_DEMUXER_SUCCESS;
}

/* Seek = select the independent segment that holds the sample, then trim. */
static int SeekSample(demux_t *demux, uint64_t sample)
{
    demux_sys_t *sys = demux->p_sys;
    if (sample > sys->h.total)
        sample = sys->h.total;
    msg_Dbg(demux, "seek to sample %"PRIu64" (segment %"PRIu64")", sample,
            sample / sys->seg_samples);
    sys->pos = sample;
    sys->discontinuity = true;
    return VLC_SUCCESS;
}

/*****************************************************************************
 * Control
 *****************************************************************************/
static int Control(demux_t *demux, int query, va_list args)
{
    demux_sys_t *sys = demux->p_sys;

    switch (query)
    {
        case DEMUX_CAN_SEEK:
            *va_arg(args, bool *) = true;
            return VLC_SUCCESS;

        case DEMUX_GET_POSITION:
            *va_arg(args, double *) = sys->h.total
                ? (double)sys->pos / (double)sys->h.total : 0.;
            return VLC_SUCCESS;

        case DEMUX_SET_POSITION:
        {
            double f = va_arg(args, double);
            if (f < 0.) f = 0.;
            if (f > 1.) f = 1.;
            return SeekSample(demux, (uint64_t)(f * (double)sys->h.total + .5));
        }

        case DEMUX_GET_TIME:
            *va_arg(args, int64_t *) = SampleToTime(sys, sys->pos);
            return VLC_SUCCESS;

        case DEMUX_SET_TIME:
            return SeekSample(demux, TimeToSample(sys, va_arg(args, int64_t)));

        case DEMUX_GET_LENGTH:
            *va_arg(args, int64_t *) = SampleToTime(sys, sys->h.total);
            return VLC_SUCCESS;

        case DEMUX_GET_META:
        {
            vlc_meta_t *dst = va_arg(args, vlc_meta_t *);
            if (!sys->meta)
                return VLC_EGENERIC;
            vlc_meta_Merge(dst, sys->meta);
            return VLC_SUCCESS;
        }

        case DEMUX_CAN_PAUSE:
        case DEMUX_SET_PAUSE_STATE:
        case DEMUX_CAN_CONTROL_PACE:
        case DEMUX_GET_PTS_DELAY:
            return vlc_stream_vaControl(demux->s, query, args);

        default:
            return VLC_EGENERIC;
    }
}
