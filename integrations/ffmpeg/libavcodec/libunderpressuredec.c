/*
 * libunderpressure Under Pressure (.upa) decoder wrapper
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
 * Under Pressure (.upa) decoder using libunderpressure.
 *
 * Input packets are "UPK1" segment packets produced by the upa demuxer in
 * upa_output=packet mode (see underpressure_ext.h); extradata is the .upa
 * file header.  Output is bit-exact:
 *   24-bit integer files -> AV_SAMPLE_FMT_S32 (MSB aligned, bits_per_raw_sample = 24)
 *   32-bit float files   -> AV_SAMPLE_FMT_FLT
 * Lossy down-conversion to S16 is intentionally left to swresample.
 */

#include <underpressure_ext.h>

#include "libavutil/channel_layout.h"
#include "libavutil/intreadwrite.h"
#include "libavutil/mem.h"
#include "libavutil/opt.h"
#include "avcodec.h"
#include "codec_internal.h"
#include "decode.h"

typedef struct LibUPAContext {
    UpaDecoder *dec;
    int         fmt;            /* UPA_FORMAT_* */
} LibUPAContext;

static av_cold int libupa_decode_close(AVCodecContext *avctx)
{
    LibUPAContext *c = avctx->priv_data;

    if (c->dec)
        upa_dec_close(c->dec);
    c->dec = NULL;
    return 0;
}

static av_cold int libupa_decode_init(AVCodecContext *avctx)
{
    LibUPAContext *c = avctx->priv_data;

    if (!avctx->extradata || avctx->extradata_size < 12) {
        av_log(avctx, AV_LOG_ERROR, "Missing .upa header in extradata.\n");
        return AVERROR_INVALIDDATA;
    }
    c->dec = upa_dec_open(avctx->extradata, avctx->extradata_size);
    if (!c->dec) {
        av_log(avctx, AV_LOG_ERROR, "libunderpressure: %s\n", upa_last_error());
        return AVERROR_EXTERNAL;
    }
    c->fmt = upa_dec_format(c->dec);
    avctx->sample_rate = upa_dec_sample_rate(c->dec);
    if (c->fmt == UPA_FORMAT_FLOAT32) {
        avctx->sample_fmt           = AV_SAMPLE_FMT_FLT;
        avctx->bits_per_raw_sample  = 32;
    } else if (c->fmt == UPA_FORMAT_INT24) {
        avctx->sample_fmt           = AV_SAMPLE_FMT_S32;
        avctx->bits_per_raw_sample  = 24;
    } else {
        return AVERROR_INVALIDDATA;
    }
    if (avctx->ch_layout.nb_channels <= 0) {
        av_log(avctx, AV_LOG_ERROR, "Channel count must be set by the demuxer.\n");
        return AVERROR_INVALIDDATA;
    }
    return 0;
}

static int libupa_decode(AVCodecContext *avctx, AVFrame *frame,
                         int *got_frame_ptr, AVPacket *pkt)
{
    LibUPAContext *c = avctx->priv_data;
    uint32_t nb_samples, nb_ch;
    size_t   cap;
    int ret;

    if (upa_dec_packet_info(c->dec, pkt->data, pkt->size, &nb_samples, &nb_ch) != 0) {
        av_log(avctx, AV_LOG_ERROR, "libunderpressure: %s\n", upa_last_error());
        return AVERROR_INVALIDDATA;
    }
    if (nb_ch != (uint32_t)avctx->ch_layout.nb_channels) {
        av_log(avctx, AV_LOG_ERROR, "Packet has %u channels, stream was opened with %d.\n",
               nb_ch, avctx->ch_layout.nb_channels);
        return AVERROR_INVALIDDATA;
    }
    if (!nb_samples || nb_samples > INT_MAX / 8)
        return AVERROR_INVALIDDATA;

    frame->nb_samples = nb_samples;
    if ((ret = ff_get_buffer(avctx, frame, 0)) < 0)
        return ret;

    cap = (size_t)nb_samples * nb_ch * 4;
    if (upa_dec_decode(c->dec, pkt->data, pkt->size, frame->data[0], cap) != 0) {
        av_log(avctx, AV_LOG_ERROR, "libunderpressure: %s\n", upa_last_error());
        return AVERROR_INVALIDDATA;
    }
    *got_frame_ptr = 1;
    return pkt->size;
}

const FFCodec ff_libunderpressure_decoder = {
    .p.name         = "libunderpressure",
    CODEC_LONG_NAME("libunderpressure Under Pressure (UPA) lossless tree audio"),
    .p.type         = AVMEDIA_TYPE_AUDIO,
    .p.id           = AV_CODEC_ID_UNDERPRESSURE,
    .priv_data_size = sizeof(LibUPAContext),
    .init           = libupa_decode_init,
    .close          = libupa_decode_close,
    FF_CODEC_DECODE_CB(libupa_decode),
    .p.capabilities = AV_CODEC_CAP_DR1 | AV_CODEC_CAP_CHANNEL_CONF,
    .caps_internal  = FF_CODEC_CAP_NOT_INIT_THREADSAFE |
                      FF_CODEC_CAP_INIT_CLEANUP,
    .p.sample_fmts  = (const enum AVSampleFormat[]) { AV_SAMPLE_FMT_S32,
                                                      AV_SAMPLE_FMT_FLT,
                                                      AV_SAMPLE_FMT_NONE },
    .p.wrapper_name = "libunderpressure",
};
