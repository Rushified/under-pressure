/*
 * UnderPressurePlayer.clap - CLAP 1.2 plugin wrapping core/upa_daw_engine (plain C, official CLAP headers).
 *
 * Audio ports : out 0 "Main" stereo  = Level 1 stereo root (ROOT mode) or bed channels 0/1 (ALL mode)
 *               out 1 "Bed"  16 ch   = every master channel (ALL mode), silent in ROOT mode
 * Parameters  : Gain (dB), Monitor (Root/All), Host Sync, Position (s, read-only),
 *               Object N Azimuth / Elevation / Distance (read-only, Level 3 spatial leaves, N < 8)
 * File        : clap.state (path + settings) or the custom extension "com.underpressure.player.file/1".
 * Apache-2.0.
 */
#define _POSIX_C_SOURCE 200809L
#include <clap/clap.h>
#include <math.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "upa_daw_engine.h"
#include "upa_clap_ext.h"

enum { P_GAIN = 0, P_MODE, P_SYNC, P_POS, P_OBJ0, N_OBJ_PARAMS = 8, P_STEP = P_OBJ0 + 3 * N_OBJ_PARAMS, P_COUNT };

typedef struct {
    clap_plugin_t plugin; const clap_host_t *host; UpaDawEngine *eng;
    double sr; uint32_t max_frames; int active;
    double gain_db; int mode, sync, step;   /* main-thread copies; the audio thread owns the engine values */
    double ro[P_COUNT];               /* last read-only values sent to the host */
    _Atomic int ready, in_process; float *bed_tmp[UPA_DAW_MAX_OUT]; float *bed_mem;
} Plug;

static const char *const k_features[] = { CLAP_PLUGIN_FEATURE_INSTRUMENT, CLAP_PLUGIN_FEATURE_SAMPLER, CLAP_PLUGIN_FEATURE_UTILITY,
    CLAP_PLUGIN_FEATURE_STEREO, CLAP_PLUGIN_FEATURE_SURROUND, NULL };
static const clap_plugin_descriptor_t k_desc = {
    CLAP_VERSION_INIT, "com.underpressure.player", "Under Pressure Player", "Under Pressure", "https://github.com/Rushified/under-pressure",
    "", "", "2.3.1", "Lossless .upa playback: Level 1 stereo root or full multichannel bed, host-synced, Level 3 object parameters", k_features };

static Plug *P(const clap_plugin_t *p) { return (Plug *)p->plugin_data; }
static void apply_settings(Plug *p) { upa_daw_set_stepped_start(p->eng, p->step); upa_daw_set_gain_db(p->eng, (float)p->gain_db); upa_daw_set_mode(p->eng, (UpaMonitorMode)p->mode); }

/* ---------- file loading (main thread) ---------- */
static bool load_file(const clap_plugin_t *plugin, const char *path) {
    Plug *p = P(plugin); atomic_store(&p->ready, 0);
    while (atomic_load(&p->in_process)) { struct timespec t = { 0, 200000 }; nanosleep(&t, NULL); } /* let a running process() finish */
    int rc = upa_daw_load(p->eng, path, (UpaMonitorMode)p->mode);
    if (rc == 0) { upa_daw_set_gain_db(p->eng, (float)p->gain_db); if (p->max_frames) upa_daw_wait_ready(p->eng, p->max_frames * 4, 2000); }
    atomic_store(&p->ready, 1);
    if (p->host && p->host->request_callback) { /* params (object names) changed */ }
    return rc == 0;
}
static const char *file_path(const clap_plugin_t *plugin) { return upa_daw_loaded(P(plugin)->eng) ? upa_daw_path(P(plugin)->eng) : NULL; }
static const char *file_error(const clap_plugin_t *plugin) { return upa_daw_last_error(P(plugin)->eng); }
static const upa_clap_plugin_file_t k_file_ext = { load_file, file_path, file_error };

/* ---------- lifecycle ---------- */
static bool p_init(const clap_plugin_t *plugin) { Plug *p = P(plugin); p->eng = upa_daw_create(); p->sync = 1; p->step = 1; atomic_store(&p->ready, 1);
    const char *env = getenv("UPA_CLAP_FILE"); if (p->eng && env && *env) load_file(plugin, env); return p->eng != NULL; }
static void p_destroy(const clap_plugin_t *plugin) { Plug *p = P(plugin); upa_daw_destroy(p->eng); free(p->bed_mem); free(p); }
static bool p_activate(const clap_plugin_t *plugin, double sr, uint32_t minf, uint32_t maxf) {
    Plug *p = P(plugin); (void)minf; p->sr = sr; p->max_frames = maxf;
    if (upa_daw_prepare(p->eng, maxf)) return false;
    free(p->bed_mem); p->bed_mem = calloc((size_t)maxf * UPA_DAW_MAX_OUT, sizeof(float)); if (!p->bed_mem) return false;
    for (int c = 0; c < UPA_DAW_MAX_OUT; c++) p->bed_tmp[c] = p->bed_mem + (size_t)c * maxf;
    if (upa_daw_loaded(p->eng)) upa_daw_wait_ready(p->eng, maxf * 4, 2000); /* pre-roll so the first block is real audio */
    p->active = 1; return true;
}
static void p_deactivate(const clap_plugin_t *plugin) { P(plugin)->active = 0; }
static bool p_start(const clap_plugin_t *plugin) { (void)plugin; return true; }
static void p_stop(const clap_plugin_t *plugin) { (void)plugin; }
static void p_reset(const clap_plugin_t *plugin) { Plug *p = P(plugin); if (upa_daw_loaded(p->eng)) upa_daw_seek(p->eng, upa_daw_position(p->eng)); }
static void p_on_main(const clap_plugin_t *plugin) { (void)plugin; }

/* ---------- params ---------- */
static uint32_t pr_count(const clap_plugin_t *plugin) { (void)plugin; return P_COUNT; }
static bool pr_info(const clap_plugin_t *plugin, uint32_t i, clap_param_info_t *info) {
    Plug *p = P(plugin); if (i >= P_COUNT) return false; memset(info, 0, sizeof *info); info->id = i;
    switch (i) {
    case P_GAIN: snprintf(info->name, sizeof info->name, "Gain"); info->min_value = -60; info->max_value = 12; info->default_value = 0;
        info->flags = CLAP_PARAM_IS_AUTOMATABLE; break;
    case P_MODE: snprintf(info->name, sizeof info->name, "Monitor"); info->max_value = 1; info->flags = CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM | CLAP_PARAM_IS_AUTOMATABLE; break;
    case P_SYNC: snprintf(info->name, sizeof info->name, "Host Sync"); info->max_value = 1; info->default_value = 1; info->flags = CLAP_PARAM_IS_STEPPED; break;
    case P_STEP: snprintf(info->name, sizeof info->name, "Stepped Start"); info->max_value = 1; info->default_value = 1; info->flags = CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE; break;
    case P_POS: snprintf(info->name, sizeof info->name, "Position"); info->max_value = 86400; info->flags = CLAP_PARAM_IS_READONLY; break;
    default: { int o = (int)(i - P_OBJ0) / 3, k = (int)(i - P_OBJ0) % 3; static const char *const nm[3] = { "Azimuth", "Elevation", "Distance" };
        const char *on = o < upa_daw_object_count(p->eng) ? upa_daw_object_name(p->eng, o) : "";
        snprintf(info->name, sizeof info->name, "Object %d %s", o + 1, nm[k]);
        snprintf(info->module, sizeof info->module, "Level 3 Spatial/Object %d%s%s", o + 1, *on ? " " : "", on);
        info->min_value = k == 0 ? -180 : k == 1 ? -90 : 0; info->max_value = k == 0 ? 180 : k == 1 ? 90 : 100; info->default_value = k == 2 ? 1 : 0;
        info->flags = CLAP_PARAM_IS_READONLY; }
    }
    return true;
}
static double ro_value(Plug *p, clap_id id) {
    if (id == P_POS) return upa_daw_loaded(p->eng) ? (double)upa_daw_position(p->eng) / upa_daw_sample_rate(p->eng) : 0;
    UpaDawObject ob[N_OBJ_PARAMS]; int o = (int)(id - P_OBJ0) / 3, k = (int)(id - P_OBJ0) % 3;
    double t = upa_daw_loaded(p->eng) ? (double)upa_daw_position(p->eng) / upa_daw_sample_rate(p->eng) : 0;
    int n = upa_daw_objects_at(p->eng, t, ob, N_OBJ_PARAMS); if (o >= n) return k == 2 ? 1 : 0;
    return k == 0 ? ob[o].azimuth_deg : k == 1 ? ob[o].elevation_deg : ob[o].distance_m;
}
static bool pr_value(const clap_plugin_t *plugin, clap_id id, double *v) {
    Plug *p = P(plugin); if (id >= P_COUNT) return false;
    *v = id == P_GAIN ? p->gain_db : id == P_MODE ? p->mode : id == P_SYNC ? p->sync : id == P_STEP ? p->step : ro_value(p, id); return true;
}
static bool pr_to_text(const clap_plugin_t *plugin, clap_id id, double v, char *out, uint32_t cap) {
    (void)plugin; if (id >= P_COUNT) return false;
    if (id == P_GAIN) snprintf(out, cap, "%.1f dB", v);
    else if (id == P_MODE) snprintf(out, cap, "%s", v >= 0.5 ? "All channels (bed)" : "Level 1 stereo root");
    else if (id == P_SYNC || id == P_STEP) snprintf(out, cap, "%s", v >= 0.5 ? "On" : "Off");
    else if (id == P_POS) snprintf(out, cap, "%.3f s", v);
    else snprintf(out, cap, (id - P_OBJ0) % 3 == 2 ? "%.2f m" : "%.1f deg", v);
    return true;
}
static bool pr_from_text(const clap_plugin_t *plugin, clap_id id, const char *s, double *v) {
    (void)plugin; if (id >= P_COUNT) return false;
    if (id == P_MODE) { *v = (strstr(s, "All") || strstr(s, "all") || atof(s) >= 0.5) ? 1 : 0; return true; }
    *v = atof(s); return true;
}
static void handle_event(Plug *p, const clap_event_header_t *h) {
    if (h->space_id != CLAP_CORE_EVENT_SPACE_ID || h->type != CLAP_EVENT_PARAM_VALUE) return;
    const clap_event_param_value_t *ev = (const clap_event_param_value_t *)h;
    switch (ev->param_id) {
    case P_GAIN: p->gain_db = ev->value; upa_daw_set_gain_db(p->eng, (float)ev->value); break;
    case P_MODE: p->mode = ev->value >= 0.5; upa_daw_set_mode(p->eng, (UpaMonitorMode)p->mode); break;
    case P_SYNC: p->sync = ev->value >= 0.5; break;
    case P_STEP: p->step = ev->value >= 0.5; upa_daw_set_stepped_start(p->eng, p->step); break;
    default: break;
    }
}
static void push_ro(Plug *p, const clap_output_events_t *out) {
    if (!out) return;
    for (clap_id id = P_POS; id < P_STEP; id++) {
        if (id >= P_OBJ0 && (int)(id - P_OBJ0) / 3 >= upa_daw_object_count(p->eng)) break;
        double v = ro_value(p, id); if (fabs(v - p->ro[id]) < (id == P_POS ? 0.01 : 1e-4)) continue;
        clap_event_param_value_t ev; memset(&ev, 0, sizeof ev);
        ev.header.size = sizeof ev; ev.header.space_id = CLAP_CORE_EVENT_SPACE_ID; ev.header.type = CLAP_EVENT_PARAM_VALUE;
        ev.param_id = id; ev.note_id = -1; ev.port_index = -1; ev.channel = -1; ev.key = -1; ev.value = v;
        if (out->try_push(out, &ev.header)) p->ro[id] = v;
    }
}
static void pr_flush(const clap_plugin_t *plugin, const clap_input_events_t *in, const clap_output_events_t *out) {
    Plug *p = P(plugin); uint32_t n = in ? in->size(in) : 0;
    for (uint32_t i = 0; i < n; i++) handle_event(p, in->get(in, i));
    if (!p->active) apply_settings(p);
    (void)out;
}
static const clap_plugin_params_t k_params = { pr_count, pr_info, pr_value, pr_to_text, pr_from_text, pr_flush };

/* ---------- audio ports ---------- */
static uint32_t ap_count(const clap_plugin_t *plugin, bool is_input) { (void)plugin; return is_input ? 0 : 2; }
static bool ap_get(const clap_plugin_t *plugin, uint32_t i, bool is_input, clap_audio_port_info_t *info) {
    (void)plugin; if (is_input || i > 1) return false; memset(info, 0, sizeof *info);
    info->id = i; info->in_place_pair = CLAP_INVALID_ID;
    if (i == 0) { snprintf(info->name, sizeof info->name, "Main (L1 root / bed L-R)"); info->flags = CLAP_AUDIO_PORT_IS_MAIN; info->channel_count = 2; info->port_type = CLAP_PORT_STEREO; }
    else { snprintf(info->name, sizeof info->name, "Bed (all channels)"); info->channel_count = UPA_DAW_MAX_OUT; info->port_type = NULL; }
    return true;
}
static const clap_plugin_audio_ports_t k_ports = { ap_count, ap_get };
static uint32_t lat_get(const clap_plugin_t *plugin) { (void)plugin; return 0; } /* decoded ahead: no added latency */
static const clap_plugin_latency_t k_latency = { lat_get };

/* ---------- state ---------- */
static bool st_save(const clap_plugin_t *plugin, const clap_ostream_t *s) {
    Plug *p = P(plugin); char buf[1200];
    int n = snprintf(buf, sizeof buf, "UPAS1\n%s\n%d\n%.6f\n%d\n", upa_daw_loaded(p->eng) ? upa_daw_path(p->eng) : "", p->mode, p->gain_db, p->sync);
    for (int off = 0; off < n;) { int64_t w = s->write(s, buf + off, (uint64_t)(n - off)); if (w <= 0) return false; off += (int)w; }
    return true;
}
static bool st_load(const clap_plugin_t *plugin, const clap_istream_t *s) {
    Plug *p = P(plugin); char buf[1200]; size_t n = 0; int64_t r;
    while (n < sizeof buf - 1 && (r = s->read(s, buf + n, sizeof buf - 1 - n)) > 0) n += (size_t)r;
    buf[n] = 0; if (strncmp(buf, "UPAS1\n", 6)) return false;
    char *path = buf + 6, *nl = strchr(path, '\n'); if (!nl) return false; *nl = 0;
    char *rest = nl + 1; p->mode = (int)strtol(rest, &rest, 10) ? 1 : 0; p->gain_db = strtod(rest, &rest); p->sync = (int)strtol(rest, &rest, 10) ? 1 : 0;
    if (*path) return load_file(plugin, path);
    return true;
}
static const clap_plugin_state_t k_state = { st_save, st_load };

static const void *p_ext(const clap_plugin_t *plugin, const char *id) {
    (void)plugin;
    if (!strcmp(id, CLAP_EXT_PARAMS)) return &k_params;
    if (!strcmp(id, CLAP_EXT_AUDIO_PORTS)) return &k_ports;
    if (!strcmp(id, CLAP_EXT_STATE)) return &k_state;
    if (!strcmp(id, CLAP_EXT_LATENCY)) return &k_latency;
    if (!strcmp(id, UPA_CLAP_EXT_FILE)) return &k_file_ext;
    return NULL;
}

/* ---------- process (audio thread: wait-free, no allocation) ---------- */
static clap_process_status p_process(const clap_plugin_t *plugin, const clap_process_t *pr) {
    Plug *p = P(plugin); const uint32_t n = pr->frames_count;
    atomic_store_explicit(&p->in_process, 1, memory_order_seq_cst);
    uint32_t nev = pr->in_events ? pr->in_events->size(pr->in_events) : 0;
    for (uint32_t i = 0; i < nev; i++) handle_event(p, pr->in_events->get(pr->in_events, i));
    float **main = pr->audio_outputs_count > 0 ? pr->audio_outputs[0].data32 : NULL;
    uint32_t main_ch = pr->audio_outputs_count > 0 ? pr->audio_outputs[0].channel_count : 0;
    float **bed = pr->audio_outputs_count > 1 ? pr->audio_outputs[1].data32 : NULL;
    uint32_t bed_ch = pr->audio_outputs_count > 1 ? pr->audio_outputs[1].channel_count : 0;
    if (!atomic_load_explicit(&p->ready, memory_order_seq_cst) || !upa_daw_loaded(p->eng) || n > p->max_frames) {
        for (uint32_t c = 0; c < main_ch; c++) memset(main[c], 0, n * sizeof(float));
        for (uint32_t c = 0; c < bed_ch; c++) memset(bed[c], 0, n * sizeof(float));
        atomic_store_explicit(&p->in_process, 0, memory_order_release); return CLAP_PROCESS_CONTINUE;
    }
    int playing = 1;
    if (p->sync && pr->transport) {
        const clap_event_transport_t *tr = pr->transport;
        playing = (tr->flags & CLAP_TRANSPORT_IS_PLAYING) != 0;
        if (tr->flags & CLAP_TRANSPORT_HAS_SECONDS_TIMELINE) {
            double secs = (double)tr->song_pos_seconds / (double)CLAP_SECTIME_FACTOR;
            uint64_t hs = secs <= 0 ? 0 : (uint64_t)llround(secs * upa_daw_sample_rate(p->eng));
            upa_daw_sync_transport(p->eng, playing, hs);
        }
    }
    if (upa_daw_mode(p->eng) == UPA_MON_ROOT) {
        float *o[2] = { main_ch > 0 ? main[0] : p->bed_tmp[0], main_ch > 1 ? main[1] : p->bed_tmp[1] };
        upa_daw_process(p->eng, o, 2, n, playing);
        for (uint32_t c = 0; c < bed_ch; c++) memset(bed[c], 0, n * sizeof(float));
    } else {
        float *o[UPA_DAW_MAX_OUT];
        for (uint32_t c = 0; c < UPA_DAW_MAX_OUT; c++) o[c] = c < bed_ch ? bed[c] : p->bed_tmp[c];
        upa_daw_process(p->eng, o, UPA_DAW_MAX_OUT, n, playing);
        for (uint32_t c = 0; c < main_ch && c < 2; c++) memcpy(main[c], o[c], n * sizeof(float));
    }
    push_ro(p, pr->out_events);
    atomic_store_explicit(&p->in_process, 0, memory_order_release);
    return CLAP_PROCESS_CONTINUE;
}

/* ---------- factory / entry ---------- */
static const clap_plugin_t *f_create(const clap_plugin_factory_t *f, const clap_host_t *host, const char *id) {
    (void)f; if (!clap_version_is_compatible(host->clap_version) || strcmp(id, k_desc.id)) return NULL;
    Plug *p = calloc(1, sizeof *p); if (!p) return NULL; p->host = host;
    p->plugin.desc = &k_desc; p->plugin.plugin_data = p; p->plugin.init = p_init; p->plugin.destroy = p_destroy;
    p->plugin.activate = p_activate; p->plugin.deactivate = p_deactivate; p->plugin.start_processing = p_start;
    p->plugin.stop_processing = p_stop; p->plugin.reset = p_reset; p->plugin.process = p_process;
    p->plugin.get_extension = p_ext; p->plugin.on_main_thread = p_on_main;
    return &p->plugin;
}
static uint32_t f_count(const clap_plugin_factory_t *f) { (void)f; return 1; }
static const clap_plugin_descriptor_t *f_desc(const clap_plugin_factory_t *f, uint32_t i) { (void)f; return i == 0 ? &k_desc : NULL; }
static const clap_plugin_factory_t k_factory = { f_count, f_desc, f_create };
static bool e_init(const char *path) { (void)path; return true; }
static void e_deinit(void) {}
static const void *e_factory(const char *id) { return !strcmp(id, CLAP_PLUGIN_FACTORY_ID) ? &k_factory : NULL; }
CLAP_EXPORT const clap_plugin_entry_t clap_entry = { CLAP_VERSION_INIT, e_init, e_deinit, e_factory };
