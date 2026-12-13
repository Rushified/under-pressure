/*
 * Under Pressure (.upa) demuxer
 * Copyright (c) 2026 Under Pressure contributors
 *
 * This file is part of FFmpeg.
 *
 * FFmpeg is free software; you can redistribute it and/or
 * modify it under the terms of the GNU Lesser General Public
 * License as published by the Free Software Foundation; either
 * version 2.1 of the License, or (at your option) any later version.
 *
 * FFmpeg is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
 * Lesser General Public License for more details.
 *
 * You should have received a copy of the GNU Lesser General Public
 * License along with FFmpeg; if not, write to the Free Software
 * Foundation, Inc., 51 Franklin Street, Fifth Floor, Boston, MA 02110-1301 USA
 */

/**
 * @file
 * Under Pressure (.upa) demuxer.
 *
 * A .upa file is a tree: a Level 1 stereo root, Level 2 per-channel branches and
 * Level 3 spatial leaves, stored per 1-second segment behind a front-loaded byte
 * offset index.  The demuxer parses the header and the index itself (no external
 * library needed) and exports one packet per segment.  Two output modes:
 *
 *  - upa_output=packet : AV_CODEC_ID_UNDERPRESSURE packets ("UPK1": only the byte
 *    ranges of the selected branches), extradata = the .upa file header.
 *    Decoded by libavcodec/libunderpressuredec.c.  This is the upstream design.
 *  - upa_output=pcm    : the demuxer asks libunderpressure to decode each segment
 *    and exports AV_CODEC_ID_PCM_S24LE / PCM_F32LE packets (bit-exact), so any
 *    FFmpeg-based player works without a decoder wrapper.
 *
 * upa_mode selects what is exposed: all channels (default) or the Level 1
 * stereo root only (only root bytes are read from the file).
 */

#include "config.h"
#include "config_components.h"

#include "libavutil/avstring.h"
#include "libavutil/bprint.h"
#include "libavutil/channel_layout.h"
#include "libavutil/intreadwrite.h"
#include "libavutil/mem.h"
#include "libavutil/opt.h"
#include "libavutil/parseutils.h"
#include "avformat.h"
#include "avio_internal.h"
#include "demux.h"
#include "internal.h"

#if CONFIG_LIBUNDERPRESSURE
#include <underpressure_ext.h>
#endif

#define UPA_MAGIC            "UPA1"
#define UPA_NONE16           0xFFFF
#define UPA_MAX_HEADER       (1 << 24)
#define UPA_MAX_BRANCHES     8192
#define UPA_MAX_CHANNELS     4096
#define UPA_BR_ROOT          0
#define UPA_BR_CHANNEL       1
#define UPA_BR_SPATIAL       2
#define UPA_FMT_INT24        1
#define UPA_FMT_FLOAT32      2
#define UPA_PKT_VERSION      1

enum { UPA_MODE_ALL, UPA_MODE_STEREO_ROOT };
enum { UPA_OUT_PCM, UPA_OUT_PACKET };

typedef struct UPABranch {
    uint8_t  kind, level;
    uint16_t channel, parent;
    char     name[256];
} UPABranch;

typedef struct UPAPreset {
    char      name[256];
    uint16_t  nb;
    uint16_t *ch;               /* 0xFFFF = Level 1 stereo root */
} UPAPreset;

typedef struct UPASegment {
    uint64_t  offset;           /* absolute offset of the first branch blob */
    uint32_t *len;              /* per branch */
    uint32_t *sum;              /* per branch checksum */
} UPASegment;

typedef struct UPAContext {
    const AVClass *class;
    /* options */
    int   mode;                 /* upa_mode */
    int   output;               /* upa_output */
    char *channels_opt;         /* upa_channels: "0,1,4-7,root" */
    char *preset_opt;           /* upa_preset */

    /* parsed header */
    uint32_t  sample_rate, frame_size, frames_per_seg, nseg;
    uint16_t  channels, root_a, root_b;
    uint8_t   format, profile, root_mode, root_pred;
    uint64_t  total_samples;
    uint64_t  spatial_off, spatial_len;
    uint32_t  header_len;
    uint32_t  nb_branches;
    uint32_t  nb_presets;
    UPABranch *branches;
    UPAPreset *presets;
    UPASegment *index;

    /* selection */
    int16_t  *sel;              /* -1 = root */
    int       nb_sel;
    int       nb_out;           /* output channels */
    uint8_t  *need;             /* per branch */
    uint32_t  cur_seg;
    uint64_t  seg_samples;

#if CONFIG_LIBUNDERPRESSURE
    UpaReader *reader;
    UpaIO      io;
    uint8_t   *pcm;
    size_t     pcm_cap;
#endif
} UPAContext;

static int upa_probe(const AVProbeData *p)
{
    if (p->buf_size < 12 || memcmp(p->buf, UPA_MAGIC, 4))
        return 0;
    if (AV_RL16(p->buf + 4) != 1)               /* container version */
        return 0;
    if (AV_RL32(p->buf + 8) < 12 || AV_RL32(p->buf + 8) > UPA_MAX_HEADER)
        return 0;
    return AVPROBE_SCORE_MAX;
}

/* ---------------------------------------------------------------- header */

static int upa_parse_header(AVFormatContext *s, uint8_t **raw)
{
    UPAContext *u = s->priv_data;
    AVIOContext *pb = s->pb;
    int64_t fsize = avio_size(pb);
    uint8_t magic[12];
    uint32_t nb, i;

    if (avio_read(pb, magic, 12) != 12 || memcmp(magic, UPA_MAGIC, 4))
        return AVERROR_INVALIDDATA;
    if (AV_RL16(magic + 4) != 1) {
        avpriv_request_sample(s, "upa container version %d", AV_RL16(magic + 4));
        return AVERROR_PATCHWELCOME;
    }
    u->header_len = AV_RL32(magic + 8);
    if (u->header_len < 12 || u->header_len > UPA_MAX_HEADER ||
        (fsize > 0 && u->header_len > fsize))
        return AVERROR_INVALIDDATA;

    /* keep an exact copy of the header: it becomes the decoder extradata */
    *raw = av_malloc(u->header_len + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!*raw)
        return AVERROR(ENOMEM);
    memcpy(*raw, magic, 12);
    if (avio_read(pb, *raw + 12, u->header_len - 12) != (int)u->header_len - 12)
        return AVERROR_INVALIDDATA;
    memset(*raw + u->header_len, 0, AV_INPUT_BUFFER_PADDING_SIZE);

    /* parse the copy with a bounds-checked cursor */
    {
        const uint8_t *p = *raw + 12, *end = *raw + u->header_len;
#define NEED(n) do { if ((size_t)(end - p) < (size_t)(n)) return AVERROR_INVALIDDATA; } while (0)
#define U8()  (p += 1, p[-1])
#define U16() (p += 2, AV_RL16(p - 2))
#define U32() (p += 4, AV_RL32(p - 4))
#define U64() (p += 8, AV_RL64(p - 8))
        NEED(4 + 1 + 1 + 2 + 4 + 4 + 8 + 4 + 1 + 2 + 2 + 1 + 4);
        u->sample_rate    = U32();
        u->format         = U8();
        u->profile        = U8();
        u->channels       = U16();
        u->frame_size     = U32();
        u->frames_per_seg = U32();
        u->total_samples  = U64();
        u->nseg           = U32();
        u->root_mode      = U8();
        u->root_a         = U16();
        u->root_b         = U16();
        u->root_pred      = U8();
        nb                = U32();
        if (!u->sample_rate || !u->frame_size || u->frame_size > (1 << 20) ||
            !u->frames_per_seg || u->frames_per_seg > (1 << 16) ||
            !u->channels || u->channels > UPA_MAX_CHANNELS ||
            !nb || nb > UPA_MAX_BRANCHES ||
            (u->format != UPA_FMT_INT24 && u->format != UPA_FMT_FLOAT32 && u->format != 3 /* v1.2 16-bit, delivered as 24-bit */) ||
            u->total_samples > (1ULL << 40))
            return AVERROR_INVALIDDATA;
        u->seg_samples = (uint64_t)u->frame_size * u->frames_per_seg;
        if ((u->total_samples + u->seg_samples - 1) / u->seg_samples != u->nseg)
            return AVERROR_INVALIDDATA;

        u->nb_branches = nb;
        u->branches = av_calloc(nb, sizeof(*u->branches));
        if (!u->branches)
            return AVERROR(ENOMEM);
        for (i = 0; i < nb; i++) {
            UPABranch *b = &u->branches[i];
            NEED(1 + 1 + 2 + 2 + 1);
            b->kind = U8(); b->level = U8(); b->channel = U16(); b->parent = U16();
            {
                int n = U8();
                NEED(n);
                memcpy(b->name, p, n); b->name[n] = 0; p += n;
            }
            if (b->kind > UPA_BR_SPATIAL ||
                (b->kind != UPA_BR_ROOT && b->channel >= u->channels))
                return AVERROR_INVALIDDATA;
        }
        if (u->branches[0].kind != UPA_BR_ROOT)
            return AVERROR_INVALIDDATA;

        NEED(2);
        u->nb_presets = U16();
        u->presets = av_calloc(u->nb_presets ? u->nb_presets : 1, sizeof(*u->presets));
        if (!u->presets)
            return AVERROR(ENOMEM);
        for (i = 0; i < u->nb_presets; i++) {
            UPAPreset *pr = &u->presets[i];
            int n, k;
            NEED(1); n = U8(); NEED(n);
            memcpy(pr->name, p, n); pr->name[n] = 0; p += n;
            NEED(2); pr->nb = U16(); NEED(2 * (size_t)pr->nb);
            pr->ch = av_malloc_array(pr->nb ? pr->nb : 1, sizeof(*pr->ch));
            if (!pr->ch)
                return AVERROR(ENOMEM);
            for (k = 0; k < pr->nb; k++)
                pr->ch[k] = U16();
        }
        NEED(16);
        u->spatial_off = U64();
        u->spatial_len = U64();
#undef NEED
#undef U8
#undef U16
#undef U32
#undef U64
    }

    /* tree index: per segment { u64 offset; per branch { u32 length, u32 checksum } } */
    {
        uint64_t ilen = (uint64_t)u->nseg * (8 + 8 * (uint64_t)nb);
        if (fsize > 0 && u->header_len + ilen > (uint64_t)fsize)
            return AVERROR_INVALIDDATA;
        u->index = av_calloc(u->nseg ? u->nseg : 1, sizeof(*u->index));
        if (!u->index)
            return AVERROR(ENOMEM);
        for (i = 0; i < u->nseg; i++) {
            UPASegment *sg = &u->index[i];
            uint32_t b;
            uint64_t o;
            sg->len = av_malloc_array(nb, sizeof(uint32_t));
            sg->sum = av_malloc_array(nb, sizeof(uint32_t));
            if (!sg->len || !sg->sum)
                return AVERROR(ENOMEM);
            sg->offset = avio_rl64(pb);
            for (b = 0, o = sg->offset; b < nb; b++) {
                sg->len[b] = avio_rl32(pb);
                sg->sum[b] = avio_rl32(pb);
                o += sg->len[b];
            }
            if (pb->error)
                return pb->error;
            if (fsize > 0 && (o > (uint64_t)fsize || sg->offset < u->header_len))
                return AVERROR_INVALIDDATA;
        }
    }
    return 0;
}

/* ------------------------------------------------------------- selection */

static int sel_push(UPAContext *u, int v)
{
    int16_t *n;
    if (u->nb_sel >= UPA_MAX_CHANNELS)
        return AVERROR(EINVAL);
    n = av_realloc_array(u->sel, u->nb_sel + 1, sizeof(*n));
    if (!n)
        return AVERROR(ENOMEM);
    u->sel = n;
    u->sel[u->nb_sel++] = v;
    return 0;
}

static int sel_channel_ok(UPAContext *u, int c)
{
    uint32_t i;
    if (c < 0)
        return 1;
    if (c >= u->channels)
        return 0;
    if ((u->root_mode == 1 || u->root_mode == 2 /* v1.2 mono root */) && (c == u->root_a || c == u->root_b))
        return 1;
    for (i = 1; i < u->nb_branches; i++)
        if (u->branches[i].kind == UPA_BR_CHANNEL && u->branches[i].channel == c)
            return 1;
    return 0;
}

static int upa_build_selection(AVFormatContext *s)
{
    UPAContext *u = s->priv_data;
    int ret, c;

    if (u->mode == UPA_MODE_STEREO_ROOT) {
        if ((ret = sel_push(u, -1)) < 0)
            return ret;
    } else if (u->preset_opt && u->preset_opt[0]) {
        uint32_t i;
        int k;
        for (i = 0; i < u->nb_presets; i++)
            if (!av_strcasecmp(u->presets[i].name, u->preset_opt))
                break;
        if (i == u->nb_presets) {
            av_log(s, AV_LOG_ERROR, "Unknown upa_preset '%s'\n", u->preset_opt);
            return AVERROR(EINVAL);
        }
        for (k = 0; k < u->presets[i].nb; k++) {
            int v = u->presets[i].ch[k] == UPA_NONE16 ? -1 : u->presets[i].ch[k];
            if (!sel_channel_ok(u, v))
                return AVERROR_INVALIDDATA;
            if ((ret = sel_push(u, v)) < 0)
                return ret;
        }
    } else if (u->channels_opt && u->channels_opt[0]) {
        char *dup = av_strdup(u->channels_opt), *tok, *save = NULL;
        if (!dup)
            return AVERROR(ENOMEM);
        for (tok = av_strtok(dup, ",+ ", &save); tok; tok = av_strtok(NULL, ",+ ", &save)) {
            int a, b;
            char *dash;
            if (!av_strcasecmp(tok, "root")) {
                ret = sel_push(u, -1);
            } else if ((dash = strchr(tok, '-')) && dash != tok) {
                a = atoi(tok); b = atoi(dash + 1);
                ret = 0;
                for (c = a; c <= b && ret >= 0; c++) {
                    if (!sel_channel_ok(u, c)) { ret = AVERROR(EINVAL); break; }
                    ret = sel_push(u, c);
                }
            } else {
                c = atoi(tok);
                ret = sel_channel_ok(u, c) ? sel_push(u, c) : AVERROR(EINVAL);
            }
            if (ret < 0) {
                av_log(s, AV_LOG_ERROR, "Bad upa_channels entry '%s'\n", tok);
                av_free(dup);
                return ret;
            }
        }
        av_free(dup);
    } else {
        for (c = 0; c < u->channels; c++)
            if ((ret = sel_push(u, c)) < 0)
                return ret;
    }
    if (!u->nb_sel)
        return AVERROR(EINVAL);

    u->nb_out = 0;
    for (c = 0; c < u->nb_sel; c++)
        u->nb_out += u->sel[c] < 0 ? 2 : 1;

    /* branches that must be read for this selection (same rule as libunderpressure) */
    u->need = av_calloc(u->nb_branches, 1);
    if (!u->need)
        return AVERROR(ENOMEM);
    {
        int any_ch = 0;
        for (c = 0; c < u->nb_sel; c++)
            if (u->sel[c] >= 0) any_ch = 1;
        for (c = 0; c < u->nb_sel; c++) {
            uint32_t i;
            if (u->sel[c] < 0) { u->need[0] = 1; continue; }
            if ((u->root_mode == 1 || u->root_mode == 2 /* v1.2 mono root */) && (u->sel[c] == u->root_a || u->sel[c] == u->root_b)) {
                u->need[0] = 1; continue;
            }
            for (i = 1; i < u->nb_branches; i++)
                if (u->branches[i].kind == UPA_BR_CHANNEL && u->branches[i].channel == u->sel[c])
                    u->need[i] = 1;
        }
        if (u->root_pred && any_ch)
            u->need[0] = 1;
    }
    return 0;
}

/* ---------------------------------------------------------------- header */

#if CONFIG_LIBUNDERPRESSURE
static int upa_io_read_at(void *opaque, uint64_t off, void *buf, size_t len)
{
    AVFormatContext *s = opaque;
    if (avio_seek(s->pb, off, SEEK_SET) < 0)
        return 1;
    return avio_read(s->pb, buf, len) == (int)len ? 0 : 1;
}
#endif

static int upa_read_header(AVFormatContext *s)
{
    UPAContext *u = s->priv_data;
    AVStream *st;
    uint8_t *raw = NULL;
    AVBPrint bp;
    int ret;

    if ((ret = upa_parse_header(s, &raw)) < 0)
        goto fail;
    if ((ret = upa_build_selection(s)) < 0)
        goto fail;

    if (u->output == UPA_OUT_PCM) {
#if CONFIG_LIBUNDERPRESSURE
        const char *path = s->url && !strncmp(s->url, "file:", 5) ? s->url + 5 : s->url;
        u->io.opaque = s;
        u->io.size   = avio_size(s->pb) > 0 ? avio_size(s->pb) : 0;
        u->io.read_at = upa_io_read_at;
        /* only hand out the path when it really is a plain local file */
        u->io.path = (path && path[0] == '/' && !strstr(s->url, "://") && (s->pb->seekable & AVIO_SEEKABLE_NORMAL)) ? path : NULL;
        u->reader = upa_open_io(&u->io);
        if (!u->reader) {
            av_log(s, AV_LOG_ERROR, "libunderpressure: %s\n", upa_last_error());
            ret = AVERROR_EXTERNAL;
            goto fail;
        }
#else
        av_log(s, AV_LOG_ERROR, "upa_output=pcm needs FFmpeg built with --enable-libunderpressure; "
               "use -upa_output packet together with the libunderpressure decoder\n");
        ret = AVERROR_DECODER_NOT_FOUND;
        goto fail;
#endif
    }

    st = avformat_new_stream(s, NULL);
    if (!st) {
        ret = AVERROR(ENOMEM);
        goto fail;
    }
    st->codecpar->codec_type  = AVMEDIA_TYPE_AUDIO;
    st->codecpar->sample_rate = u->sample_rate;
    if (u->output == UPA_OUT_PACKET) {
        st->codecpar->codec_id = AV_CODEC_ID_UNDERPRESSURE;
        st->codecpar->extradata      = raw;           /* ownership moves to codecpar */
        st->codecpar->extradata_size = u->header_len;
        raw = NULL;
    } else {
        st->codecpar->codec_id = u->format == UPA_FMT_FLOAT32 ? AV_CODEC_ID_PCM_F32LE : AV_CODEC_ID_PCM_S24LE;
    }
    st->codecpar->bits_per_coded_sample = u->format == UPA_FMT_FLOAT32 ? 32 : 24;
    st->codecpar->bits_per_raw_sample   = st->codecpar->bits_per_coded_sample;
    st->codecpar->frame_size            = u->seg_samples > INT_MAX ? 0 : (int)u->seg_samples;

    /* channel layout: native layouts for whole files / presets with 1, 2, 6 or 8 channels; an explicit
     * upa_channels list or any other count is N unordered channels (7.1 bed + objects, multi-mic masters). */
    if (u->nb_out == 2 && (u->mode == UPA_MODE_STEREO_ROOT || u->channels == 2))
        av_channel_layout_default(&st->codecpar->ch_layout, 2);
    else if (!u->channels_opt && (u->nb_out == 1 || u->nb_out == 6 || u->nb_out == 8))
        av_channel_layout_default(&st->codecpar->ch_layout, u->nb_out);
    else {
        st->codecpar->ch_layout.order       = AV_CHANNEL_ORDER_UNSPEC;
        st->codecpar->ch_layout.nb_channels = u->nb_out;
    }
    st->codecpar->block_align = u->nb_out * (u->format == UPA_FMT_FLOAT32 ? 4 : 3);
    st->codecpar->bit_rate    = 0;

    avpriv_set_pts_info(st, 64, 1, u->sample_rate);
    st->start_time = 0;
    st->duration   = u->total_samples;
    st->nb_frames  = u->nseg;
    s->duration    = av_rescale(u->total_samples, AV_TIME_BASE, u->sample_rate);
    ffstream(st)->need_parsing = AVSTREAM_PARSE_NONE;

    /* metadata */
    av_dict_set(&st->metadata, "upa_container_version", "1", 0);
    av_dict_set_int(&st->metadata, "upa_codec_profile", u->profile, 0);
    av_dict_set_int(&st->metadata, "upa_frame_size", u->frame_size, 0);
    av_dict_set_int(&st->metadata, "upa_segment_samples", u->seg_samples, 0);
    av_dict_set_int(&st->metadata, "upa_total_channels", u->channels, 0);
    av_dict_set(&st->metadata, "upa_root", u->root_mode == 1 ? "master pair" : "stereo downmix", 0);
    av_dict_set(&st->metadata, "upa_mode", u->mode == UPA_MODE_STEREO_ROOT ? "stereo_root" : "all", 0);
    av_dict_set_int(&st->metadata, "upa_spatial_leaf_bytes", u->spatial_len, 0);
    av_bprint_init(&bp, 0, AV_BPRINT_SIZE_UNLIMITED);
    {
        uint32_t i;
        for (i = 0; i < u->nb_presets; i++)
            av_bprintf(&bp, "%s%s", i ? "," : "", u->presets[i].name);
        if (av_bprint_is_complete(&bp))
            av_dict_set(&st->metadata, "upa_presets", bp.str, 0);
        av_bprint_clear(&bp);
        for (i = 1; i < u->nb_branches; i++)
            if (u->branches[i].kind == UPA_BR_CHANNEL)
                av_bprintf(&bp, "%s%s", bp.len ? "," : "", u->branches[i].name);
        if (av_bprint_is_complete(&bp))
            av_dict_set(&st->metadata, "upa_branches", bp.str, 0);
    }
    av_bprint_finalize(&bp, NULL);

    u->cur_seg = 0;
    av_freep(&raw);
    return 0;
fail:
    av_freep(&raw);
    return ret;
}

/* ---------------------------------------------------------------- packets */

static int upa_read_packet_pcm(AVFormatContext *s, AVPacket *pkt)
{
#if CONFIG_LIBUNDERPRESSURE
    UPAContext *u = s->priv_data;
    int32_t sel[UPA_MAX_CHANNELS];
    uint64_t n = 0, cnt;
    size_t need;
    int i, ret;
    int bps = u->format == UPA_FMT_FLOAT32 ? 4 : 3;

    for (i = 0; i < u->nb_sel; i++)
        sel[i] = u->sel[i];
    cnt  = FFMIN(u->seg_samples, u->total_samples - (uint64_t)u->cur_seg * u->seg_samples);
    need = cnt * u->nb_out * bps;
    if ((ret = av_new_packet(pkt, need)) < 0)
        return ret;
    if (upa_decode_segment(u->reader, u->cur_seg, sel, u->nb_sel, pkt->data, need, &n) != 0 || n != cnt) {
        av_log(s, AV_LOG_ERROR, "segment %u: %s\n", u->cur_seg, upa_last_error());
        av_packet_unref(pkt);
        return AVERROR_INVALIDDATA;
    }
    pkt->pts = pkt->dts = (int64_t)u->cur_seg * (int64_t)u->seg_samples;
    pkt->duration = cnt;
    pkt->flags |= AV_PKT_FLAG_KEY;
    pkt->stream_index = 0;
    u->cur_seg++;
    return 0;
#else
    return AVERROR_BUG;
#endif
}

/*
 * "UPK1" packet: see underpressure_ext.h (integrations/ffmpeg/include/).
 */
static int upa_read_packet_raw(AVFormatContext *s, AVPacket *pkt)
{
    UPAContext *u = s->priv_data;
    const UPASegment *sg = &u->index[u->cur_seg];
    uint64_t cnt = FFMIN(u->seg_samples, u->total_samples - (uint64_t)u->cur_seg * u->seg_samples);
    uint64_t total = 2 + 2 + 4 + 4 + 2 * (uint64_t)u->nb_sel + 2;
    uint64_t off;
    uint32_t b, nbr = 0;
    uint8_t *p;
    int ret, i;

    for (b = 0; b < u->nb_branches; b++)
        if (u->need[b]) {
            total += 2 + 4 + 4 + sg->len[b];
            nbr++;
        }
    if (total > INT_MAX - AV_INPUT_BUFFER_PADDING_SIZE)
        return AVERROR_INVALIDDATA;
    if ((ret = av_new_packet(pkt, total)) < 0)
        return ret;
    p = pkt->data;
    *p++ = UPA_PKT_VERSION;
    *p++ = 0;
    AV_WL16(p, u->nb_sel);     p += 2;
    AV_WL32(p, u->cur_seg);    p += 4;
    AV_WL32(p, cnt);           p += 4;
    for (i = 0; i < u->nb_sel; i++, p += 2)
        AV_WL16(p, (uint16_t)u->sel[i]);
    AV_WL16(p, nbr);           p += 2;

    off = sg->offset;
    for (b = 0; b < u->nb_branches; b++) {
        uint32_t len = sg->len[b];
        if (u->need[b]) {
            AV_WL16(p, b);          p += 2;
            AV_WL32(p, len);        p += 4;
            AV_WL32(p, sg->sum[b]); p += 4;
            if (len) {
                if (avio_seek(s->pb, off, SEEK_SET) < 0 || avio_read(s->pb, p, len) != (int)len) {
                    av_packet_unref(pkt);
                    return s->pb->eof_reached ? AVERROR_EOF : AVERROR(EIO);
                }
            }
            p += len;
        }
        off += len;
    }
    pkt->pts = pkt->dts = (int64_t)u->cur_seg * (int64_t)u->seg_samples;
    pkt->duration = cnt;
    pkt->flags |= AV_PKT_FLAG_KEY;
    pkt->stream_index = 0;
    u->cur_seg++;
    return 0;
}

static int upa_read_packet(AVFormatContext *s, AVPacket *pkt)
{
    UPAContext *u = s->priv_data;
    if (u->cur_seg >= u->nseg)
        return AVERROR_EOF;
    return u->output == UPA_OUT_PCM ? upa_read_packet_pcm(s, pkt)
                                    : upa_read_packet_raw(s, pkt);
}

/* Segment-granular seek: every segment is independently decodable and a keyframe. */
static int upa_read_seek(AVFormatContext *s, int stream_index, int64_t ts, int flags)
{
    UPAContext *u = s->priv_data;
    int64_t seg;

    if (stream_index != 0 || !u->nseg)
        return -1;
    ts  = FFMAX(ts, 0);
    seg = ts / (int64_t)u->seg_samples;            /* start of the containing segment */
    if (!(flags & AVSEEK_FLAG_BACKWARD) && ts % (int64_t)u->seg_samples)
        seg++;                                      /* next segment boundary at/after ts */
    u->cur_seg = FFMIN(seg, (int64_t)u->nseg);
    if (seg >= u->nseg && (flags & AVSEEK_FLAG_BACKWARD))
        u->cur_seg = u->nseg - 1;
    return 0;
}

static int upa_read_close(AVFormatContext *s)
{
    UPAContext *u = s->priv_data;
    uint32_t i;

#if CONFIG_LIBUNDERPRESSURE
    if (u->reader)
        upa_close(u->reader);
    u->reader = NULL;
#endif
    for (i = 0; u->index && i < u->nseg; i++) {
        av_freep(&u->index[i].len);
        av_freep(&u->index[i].sum);
    }
    av_freep(&u->index);
    for (i = 0; u->presets && i < u->nb_presets; i++)
        av_freep(&u->presets[i].ch);
    av_freep(&u->presets);
    av_freep(&u->branches);
    av_freep(&u->sel);
    av_freep(&u->need);
    return 0;
}

#define OFFSET(x) offsetof(UPAContext, x)
#define D AV_OPT_FLAG_DECODING_PARAM
static const AVOption upa_options[] = {
    { "upa_mode", "which part of the tree to expose", OFFSET(mode), AV_OPT_TYPE_INT, { .i64 = UPA_MODE_ALL }, 0, 1, D, .unit = "mode" },
        { "all",         "every discrete channel (Level 2)",                         0, AV_OPT_TYPE_CONST, { .i64 = UPA_MODE_ALL },         0, 0, D, .unit = "mode" },
        { "stereo_root", "Level 1 stereo root only (reads ~20% of the file)",         0, AV_OPT_TYPE_CONST, { .i64 = UPA_MODE_STEREO_ROOT }, 0, 0, D, .unit = "mode" },
    { "upa_output", "packet type exported", OFFSET(output), AV_OPT_TYPE_INT, { .i64 = UPA_OUT_PCM }, 0, 1, D, .unit = "output" },
        { "pcm",    "bit-exact PCM decoded with libunderpressure inside the demuxer", 0, AV_OPT_TYPE_CONST, { .i64 = UPA_OUT_PCM },    0, 0, D, .unit = "output" },
        { "packet", "compressed UPK1 packets for the libunderpressure decoder",       0, AV_OPT_TYPE_CONST, { .i64 = UPA_OUT_PACKET }, 0, 0, D, .unit = "output" },
    { "upa_channels", "explicit channel list, e.g. \"0,1,4-7\" or \"root\" (overrides upa_mode=all)", OFFSET(channels_opt), AV_OPT_TYPE_STRING, { .str = NULL }, 0, 0, D },
    { "upa_preset",   "channel preset stored in the file, e.g. \"bed\" or \"mains\"",                 OFFSET(preset_opt),   AV_OPT_TYPE_STRING, { .str = NULL }, 0, 0, D },
    { NULL },
};

static const AVClass upa_demuxer_class = {
    .class_name = "upa demuxer",
    .item_name  = av_default_item_name,
    .option     = upa_options,
    .version    = LIBAVUTIL_VERSION_INT,
};

const FFInputFormat ff_upa_demuxer = {
    .p.name         = "upa",
    .p.long_name    = NULL_IF_CONFIG_SMALL("Under Pressure (UPA) lossless tree audio"),
    .p.extensions   = "upa",
    .p.priv_class   = &upa_demuxer_class,
    .priv_data_size = sizeof(UPAContext),
    .flags_internal = FF_INFMT_FLAG_INIT_CLEANUP,
    .read_probe     = upa_probe,
    .read_header    = upa_read_header,
    .read_packet    = upa_read_packet,
    .read_seek      = upa_read_seek,
    .read_close     = upa_read_close,
};
