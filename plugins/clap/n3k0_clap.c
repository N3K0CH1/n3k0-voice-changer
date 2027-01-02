/* ------------------------------------------------------------------ */
/* N3K0 Voice Changer — Zero-Dependency CLAP 1.2 Audio Plugin         */
/*                                                                     */
/* Full CLAP 1.2 ABI with mandatory extensions:                       */
/*  - clap.audio-ports  (1 main stereo/mono input + 1 main output)    */
/*  - clap.latency      (exact DSP + resampler latency compensation)  */
/*  - clap.params       (automatable Formant, Pitch Mode, Target Hz,  */
/*                       Pitch Shift, Voice Mode, Denoise, Dry/Wet)   */
/*  - clap.state        (DAW preset / project serialization)          */
/*                                                                     */
/* Stage 3 upgrades:                                                  */
/*  - Pure-DSP build (`N3K0_DSP_PURE_ONLY=1`): zero ORT/RVC bloat     */
/*  - Symbol isolation: compiled with `-fvisibility=hidden`, exports  */
/*    ONLY `clap_entry`                                               */
/*  - Typed `N3k0ParamId` audio-thread updates (zero `strcmp` in RT)  */
/*  - Universal DAW sample-rate support (22.05–192 kHz via zero-alloc */
/*    16-tap Blackman-windowed sinc I/O resampler; 0-overhead 48 kHz) */
/* ------------------------------------------------------------------ */
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../../src/n3k0_dsp.h"

#ifdef _WIN32
#define CLAP_EXPORT __declspec(dllexport)
#else
#define CLAP_EXPORT __attribute__((visibility("default")))
#endif

/* Minimal ABI-compatible CLAP 1.2.0 structs (MIT) — zero external SDK required */
typedef uint32_t clap_id;
typedef struct { uint32_t major, minor, revision; } clap_version_t;
#define CLAP_VERSION_INIT {1, 2, 0}

typedef struct clap_plugin_descriptor {
    clap_version_t clap_version;
    const char *id;
    const char *name;
    const char *vendor;
    const char *url;
    const char *manual_url;
    const char *support_url;
    const char *version;
    const char *description;
    const char *const *features;
} clap_plugin_descriptor_t;

typedef struct clap_host {
    clap_version_t clap_version;
    void *host_data;
    const char *name, *vendor, *url, *version;
    const void *(*get_extension)(const struct clap_host *host, const char *extension_id);
    void (*request_restart)(const struct clap_host *host);
    void (*request_process)(const struct clap_host *host);
    void (*request_callback)(const struct clap_host *host);
} clap_host_t;

typedef struct {
    uint32_t size;
    uint32_t time;
    uint16_t space_id;
    uint16_t type;
    uint32_t flags;
} clap_event_header_t;

typedef struct {
    clap_event_header_t header;
    clap_id param_id;
    void *cookie;
    int32_t note_id;
    int16_t port_index;
    int16_t channel;
    int16_t key;
    double value;
} clap_event_param_value_t;

#define CLAP_CORE_EVENT_SPACE_ID 0
#define CLAP_EVENT_PARAM_VALUE 5

typedef struct clap_input_events {
    void *ctx;
    uint32_t (*size)(const struct clap_input_events *list);
    const clap_event_header_t *(*get)(const struct clap_input_events *list, uint32_t index);
} clap_input_events_t;

typedef struct clap_output_events {
    void *ctx;
    bool (*try_push)(const struct clap_output_events *list, const clap_event_header_t *event);
} clap_output_events_t;

typedef struct {
    float **data32;
    double **data64;
    uint32_t channel_count;
    uint32_t latency;
    uint64_t constant_mask;
} clap_audio_buffer_t;

typedef struct {
    int64_t steady_time;
    uint32_t frames_count;
    const void *transport;
    const clap_audio_buffer_t *audio_inputs;
    clap_audio_buffer_t *audio_outputs;
    uint32_t audio_inputs_count;
    uint32_t audio_outputs_count;
    const clap_input_events_t *in_events;
    const clap_output_events_t *out_events;
} clap_process_t;

typedef int32_t clap_process_status;
#define CLAP_PROCESS_CONTINUE 1

typedef struct clap_plugin {
    const clap_plugin_descriptor_t *desc;
    void *plugin_data;
    bool (*init)(const struct clap_plugin *plugin);
    void (*destroy)(const struct clap_plugin *plugin);
    bool (*activate)(const struct clap_plugin *plugin, double sr, uint32_t min_f, uint32_t max_f);
    void (*deactivate)(const struct clap_plugin *plugin);
    bool (*start_processing)(const struct clap_plugin *plugin);
    void (*stop_processing)(const struct clap_plugin *plugin);
    void (*reset)(const struct clap_plugin *plugin);
    clap_process_status (*process)(const struct clap_plugin *plugin, const clap_process_t *process);
    const void *(*get_extension)(const struct clap_plugin *plugin, const char *id);
    void (*on_main_thread)(const struct clap_plugin *plugin);
} clap_plugin_t;

/* Extension: clap.audio-ports */
#define CLAP_AUDIO_PORT_IS_MAIN (1u << 0)
#define CLAP_AUDIO_PORT_SUPPORTS_64BITS (1u << 1)
typedef struct {
    clap_id id;
    char name[256];
    uint32_t flags;
    uint32_t channel_count;
    const char *port_type;
    clap_id in_place_pair;
} clap_audio_port_info_t;

typedef struct {
    uint32_t (*count)(const clap_plugin_t *plugin, bool is_input);
    bool (*get)(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_audio_port_info_t *info);
} clap_plugin_audio_ports_t;

/* Extension: clap.latency */
typedef struct {
    uint32_t (*get)(const clap_plugin_t *plugin);
} clap_plugin_latency_t;

typedef struct {
    void (*changed)(const clap_host_t *host);
} clap_host_latency_t;

/* Extension: clap.params (CLAP 1.2 ABI bit flags) */
#define CLAP_PARAM_IS_STEPPED (1u << 0)
#define CLAP_PARAM_IS_BYPASS (1u << 4)
#define CLAP_PARAM_IS_AUTOMATABLE (1u << 5)
typedef struct {
    clap_id id;
    uint32_t flags;
    void *cookie;
    char name[256];
    char module[1024];
    double min_value;
    double max_value;
    double default_value;
} clap_param_info_t;

typedef struct {
    uint32_t (*count)(const clap_plugin_t *plugin);
    bool (*get_info)(const clap_plugin_t *plugin, uint32_t param_index, clap_param_info_t *param_info);
    bool (*get_value)(const clap_plugin_t *plugin, clap_id param_id, double *out_value);
    bool (*value_to_text)(const clap_plugin_t *plugin, clap_id param_id, double value, char *out_buf, uint32_t cap);
    bool (*text_to_value)(const clap_plugin_t *plugin, clap_id param_id, const char *text, double *out_value);
    void (*flush)(const clap_plugin_t *plugin, const clap_input_events_t *in, const clap_output_events_t *out);
} clap_plugin_params_t;

#define CLAP_PARAM_RESCAN_VALUES (1u << 0)
typedef struct {
    void (*rescan)(const clap_host_t *host, uint32_t flags);
    void (*clear)(const clap_host_t *host, clap_id param_id, uint32_t flags);
    void (*request_flush)(const clap_host_t *host);
} clap_host_params_t;

typedef struct clap_plugin_factory {
    uint32_t (*get_plugin_count)(const struct clap_plugin_factory *factory);
    const clap_plugin_descriptor_t *(*get_plugin_descriptor)(const struct clap_plugin_factory *factory, uint32_t idx);
    const clap_plugin_t *(*create_plugin)(const struct clap_plugin_factory *factory, const clap_host_t *host,
                                          const char *plugin_id);
} clap_plugin_factory_t;

typedef struct clap_plugin_entry {
    clap_version_t clap_version;
    bool (*init)(const char *plugin_path);
    void (*deinit)(void);
    const void *(*get_factory)(const char *factory_id);
} clap_plugin_entry_t;

enum {
    P_VOICE_MODE = 0,
    P_PITCH_MODE,
    P_FORMANT,
    P_TARGET_HZ,
    P_PITCH_ST,
    P_DENOISE,
    P_WET,
    P_BYPASS,
    P_AUTO_FORMANT,
    P_INTONATION,
    P_WARP,
    P_LIGHT,
    P_BREATH,
    P_FRIC,
    P_HNM,
    P_RELEARN,
    P_COUNT
};

#define N3K0_CLAP_V1_P_COUNT 8u

typedef struct {
    clap_id id;
    int engine_param_id;
    const char *name;
    double lo, hi, def;
    uint32_t flags;
} ParamSpec;

static const ParamSpec kParams[P_COUNT] = {
    {P_VOICE_MODE,   N3K0_PARAM_VOICE_MODE,   "Voice Mode",                0.0,   1.0,   0.0, CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE},
    {P_PITCH_MODE,   N3K0_PARAM_PITCH_MODE,   "Pitch Mode",                0.0,   2.0,   2.0, CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE},
    {P_FORMANT,      N3K0_PARAM_FORMANT,      "Timbre / Formant Ratio",    0.70,  1.50,  1.19, CLAP_PARAM_IS_AUTOMATABLE},
    {P_TARGET_HZ,    N3K0_PARAM_TARGET_HZ,    "Target Pitch",              80.0,  400.0, 185.0, CLAP_PARAM_IS_AUTOMATABLE},
    {P_PITCH_ST,     N3K0_PARAM_PITCH_ST,     "Fixed Pitch Shift",        -12.0,  12.0,  6.0, CLAP_PARAM_IS_AUTOMATABLE},
    {P_DENOISE,      N3K0_PARAM_DENOISE,      "Pre-Denoiser",              0.0,   1.0,   0.0, CLAP_PARAM_IS_AUTOMATABLE},
    {P_WET,          N3K0_PARAM_WET,          "Effect Mix",                0.0,   1.0,   1.0, CLAP_PARAM_IS_AUTOMATABLE},
    {P_BYPASS,       N3K0_PARAM_BYPASS,       "A/B Bypass",                0.0,   1.0,   0.0, CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_BYPASS | CLAP_PARAM_IS_AUTOMATABLE},
    {P_AUTO_FORMANT, N3K0_PARAM_AUTO_FORMANT, "Adapt to My Voice",         0.0,   1.0,   1.0, CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE},
    {P_INTONATION,   N3K0_PARAM_INTONATION,   "Intonation",                0.50,  2.00,  1.25, CLAP_PARAM_IS_AUTOMATABLE},
    {P_WARP,         N3K0_PARAM_WARP,         "Fant Formant Warp",         0.00,  1.50,  0.50, CLAP_PARAM_IS_AUTOMATABLE},
    {P_LIGHT,        N3K0_PARAM_LIGHT,        "Vocal Weight / Lightness",  0.00,  1.00,  0.30, CLAP_PARAM_IS_AUTOMATABLE},
    {P_BREATH,       N3K0_PARAM_BREATH,       "Breathiness / Air",         0.00,  1.00,  0.30, CLAP_PARAM_IS_AUTOMATABLE},
    {P_FRIC,         N3K0_PARAM_FRIC,         "Sibilance Lift",            0.75,  1.25,  1.00, CLAP_PARAM_IS_AUTOMATABLE},
    {P_HNM,          N3K0_PARAM_HNM,          "HNM Residual Split",        0.0,   1.0,   1.0, CLAP_PARAM_IS_AUTOMATABLE},
    {P_RELEARN,      N3K0_PARAM_RELEARN,      "Relearn Voice Profile",     0.0,   1.0,   0.0, CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE},
};

/* ------------------------------------------------------------------ */
/* Zero-allocation 16-tap Blackman-windowed sinc I/O resampler        */
/* Precomputes a 256-phase LUT in plug_activate (zero trig on RT!).   */
/* Used only when host_sr != 48 kHz (48 kHz runs with 0 overhead!).   */
/* ------------------------------------------------------------------ */
#define CLAP_SINC_TAPS 16
#define CLAP_SINC_MASK (CLAP_SINC_TAPS - 1)
#define CLAP_SINC_PHASES 256
#define CLAP_SINC_DELAY 8.0
#define CLAP_OUT_FIFO_CAP 4096
#define CLAP_OUT_FIFO_MASK (CLAP_OUT_FIFO_CAP - 1)

typedef struct {
    float hist[CLAP_SINC_TAPS];
    unsigned wpos;
    double phase;
    double step; /* in_sr / out_sr */
    double fc;   /* anti-aliasing cutoff in cycles per input sample */
    float lut[CLAP_SINC_PHASES + 1][CLAP_SINC_TAPS];
} ClapSincResamp;

static void clap_resamp_init(ClapSincResamp *r, double in_sr, double out_sr) {
    memset(r, 0, sizeof(*r));
    r->step = in_sr / out_sr;
    double ratio = out_sr / in_sr;
    r->fc = 0.45 * (ratio < 1.0 ? ratio : 1.0);
    const double two_pi_fc = 2.0 * M_PI * r->fc;
    for (int ph = 0; ph <= CLAP_SINC_PHASES; ph++) {
        double frac = (double)ph / (double)CLAP_SINC_PHASES;
        double wsum = 0.0;
        double tmp[CLAP_SINC_TAPS];
        for (int k = 0; k < CLAP_SINC_TAPS; k++) {
            double d = 7.0 + frac - (double)k;
            double u = (d + 8.0) * (1.0 / 16.0);
            double win = 0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u);
            double h = (fabs(d) < 1e-7) ? (2.0 * r->fc) : (sin(two_pi_fc * d) / (M_PI * d));
            tmp[k] = h * win;
            wsum += tmp[k];
        }
        double inv = (wsum > 1e-9) ? (1.0 / wsum) : 0.0;
        for (int k = 0; k < CLAP_SINC_TAPS; k++) {
            r->lut[ph][k] = (float)(tmp[k] * inv);
        }
    }
}

static inline void clap_resamp_reset(ClapSincResamp *r) {
    memset(r->hist, 0, sizeof(r->hist));
    r->wpos = 0u;
    r->phase = 0.0;
}

static inline float clap_resamp_eval(const ClapSincResamp *r) {
    double scaled = r->phase * (double)CLAP_SINC_PHASES;
    int idx = (int)scaled;
    if (idx < 0) idx = 0;
    if (idx >= CLAP_SINC_PHASES) idx = CLAP_SINC_PHASES - 1;
    float alpha = (float)(scaled - (double)idx);
    const float *c0 = r->lut[idx];
    const float *c1 = r->lut[idx + 1];
    float acc0 = 0.0f;
    float acc1 = 0.0f;
    unsigned base = r->wpos - (unsigned)CLAP_SINC_TAPS;
    for (int k = 0; k < CLAP_SINC_TAPS; k++) {
        float s = r->hist[(base + (unsigned)k) & CLAP_SINC_MASK];
        acc0 += c0[k] * s;
        acc1 += c1[k] * s;
    }
    return acc0 + alpha * (acc1 - acc0);
}

typedef struct {
    clap_plugin_t plugin;
    const clap_host_t *host;
    N3k0Dsp *dsp;
    uint64_t pvals_bits[P_COUNT];
    uint32_t pvals_dirty_mask;
    int relearn_pending;
    uint32_t reported_lat;
    uint32_t restart_req_lat;
    int lat_dirty;
    int is_active;

    /* Native 48 kHz direct path */
    double host_sr;
    int resamp_active;
    float in_fifo[256];
    float out_fifo[256];
    int fill;

    /* Universal host_sr != 48 kHz resampling path */
    ClapSincResamp rs_in;
    ClapSincResamp rs_out;
    float rs_out_fifo[CLAP_OUT_FIFO_CAP];
    unsigned rs_out_rpos;
    unsigned rs_out_wpos;
    uint32_t rs_prefill_host;
} N3k0ClapInst;

static inline double clap_load_f64(const uint64_t *slot) {
    uint64_t bits = __atomic_load_n(slot, __ATOMIC_ACQUIRE);
    double v;
    memcpy(&v, &bits, sizeof(v));
    return v;
}

static inline void clap_store_f64(uint64_t *slot, double v) {
    uint64_t bits;
    memcpy(&bits, &v, sizeof(bits));
    __atomic_store_n(slot, bits, __ATOMIC_RELEASE);
}

static uint32_t clap_calc_host_latency(const N3k0ClapInst *inst) {
    if (!inst || !inst->dsp) return 4096u;
    uint32_t dsp_lat_48k = n3k0_dsp_get_latency_samples(inst->dsp);
    if (!inst->resamp_active) {
        return 256u + dsp_lat_48k;
    }
    double scale = inst->host_sr / 48000.0;
    double total = (double)inst->rs_prefill_host + CLAP_SINC_DELAY +
                   ((double)dsp_lat_48k + CLAP_SINC_DELAY) * scale;
    return total > 1.0 ? (uint32_t)llround(total) : 256u;
}

static void clap_reset_io_buffers(N3k0ClapInst *inst, int reinit_lut) {
    inst->fill = 0;
    memset(inst->in_fifo, 0, sizeof(inst->in_fifo));
    memset(inst->out_fifo, 0, sizeof(inst->out_fifo));
    if (inst->resamp_active) {
        if (reinit_lut) {
            clap_resamp_init(&inst->rs_in, inst->host_sr, 48000.0);
            clap_resamp_init(&inst->rs_out, 48000.0, inst->host_sr);
        } else {
            clap_resamp_reset(&inst->rs_in);
            clap_resamp_reset(&inst->rs_out);
        }
        memset(inst->rs_out_fifo, 0, sizeof(inst->rs_out_fifo));
        inst->rs_out_rpos = 0u;
        inst->rs_out_wpos = inst->rs_prefill_host;
    }
}

static const char *const kFeatures[] = {"audio-effect", "pitch-shifter", "voice", "mono", "stereo", NULL};

#ifndef N3K0_VERSION
#define N3K0_VERSION "6.1.8"
#endif

static const clap_plugin_descriptor_t kDesc = {
    .clap_version = CLAP_VERSION_INIT,
    .id = "com.n3k0.voice-changer",
    .name = "N3K0 Voice Changer",
    .vendor = "N3K0CH1",
    .url = "https://github.com/N3K0CH1/n3k0-voice-changer",
    .manual_url = "https://github.com/N3K0CH1/n3k0-voice-changer",
    .support_url = "https://github.com/N3K0CH1/n3k0-voice-changer/issues",
    .version = N3K0_VERSION,
    .description = "Real-time adaptive voice feminization & masculinization DSP plugin",
    .features = kFeatures,
};

static void clap_apply_event_flush(N3k0ClapInst *inst, const clap_event_header_t *hdr) {
    if (!hdr || hdr->space_id != CLAP_CORE_EVENT_SPACE_ID || hdr->type != CLAP_EVENT_PARAM_VALUE ||
        hdr->size < sizeof(clap_event_param_value_t))
        return;
    const clap_event_param_value_t *ev = (const clap_event_param_value_t *)hdr;
    if (ev->param_id >= P_COUNT || !isfinite(ev->value)) return;
    const ParamSpec *sp = &kParams[ev->param_id];
    double v = ev->value < sp->lo ? sp->lo : (ev->value > sp->hi ? sp->hi : ev->value);
    if (ev->param_id == P_RELEARN) {
        /* Momentary trigger: every >= 0.5 event queues relearn; keep stored value at 0.0 */
        clap_store_f64(&inst->pvals_bits[P_RELEARN], 0.0);
        if (v >= 0.5) {
            __atomic_store_n(&inst->relearn_pending, 1, __ATOMIC_RELEASE);
        }
        return;
    }
    clap_store_f64(&inst->pvals_bits[ev->param_id], v);
    __atomic_fetch_or(&inst->pvals_dirty_mask, 1u << ev->param_id, __ATOMIC_RELEASE);
}

static void clap_apply_event_rt(N3k0ClapInst *inst, const clap_event_header_t *hdr) {
    if (!hdr || hdr->space_id != CLAP_CORE_EVENT_SPACE_ID || hdr->type != CLAP_EVENT_PARAM_VALUE ||
        hdr->size < sizeof(clap_event_param_value_t))
        return;
    const clap_event_param_value_t *ev = (const clap_event_param_value_t *)hdr;
    if (ev->param_id >= P_COUNT || !isfinite(ev->value)) return;
    const ParamSpec *sp = &kParams[ev->param_id];
    double v = ev->value < sp->lo ? sp->lo : (ev->value > sp->hi ? sp->hi : ev->value);
    if (ev->param_id == P_RELEARN) {
        /* Momentary trigger: every >= 0.5 event triggers relearn; keep stored value at 0.0 */
        clap_store_f64(&inst->pvals_bits[P_RELEARN], 0.0);
        if (v >= 0.5) {
            if (inst->dsp) {
                n3k0_dsp_set_param_id_rt(inst->dsp, sp->engine_param_id, 1.0);
            } else {
                __atomic_store_n(&inst->relearn_pending, 1, __ATOMIC_RELEASE);
            }
        }
        return;
    }
    clap_store_f64(&inst->pvals_bits[ev->param_id], v);
    if (inst->dsp) n3k0_dsp_set_param_id_rt(inst->dsp, sp->engine_param_id, v);
}

static uint32_t ap_count(const clap_plugin_t *p, bool is_in) { (void)p; (void)is_in; return 1; }
static bool ap_get(const clap_plugin_t *p, uint32_t idx, bool is_in, clap_audio_port_info_t *info) {
    (void)p;
    if (idx != 0 || !info) return false;
    memset(info, 0, sizeof(*info));
    info->id = is_in ? 0u : 1u;
    snprintf(info->name, sizeof(info->name), "%s", is_in ? "Main Input" : "Main Output");
    info->flags = CLAP_AUDIO_PORT_IS_MAIN | CLAP_AUDIO_PORT_SUPPORTS_64BITS;
    info->channel_count = 2;
    info->port_type = "stereo";
    info->in_place_pair = is_in ? 1u : 0u;
    return true;
}
static const clap_plugin_audio_ports_t kAudioPorts = {ap_count, ap_get};

static uint32_t lat_get(const clap_plugin_t *p) {
    const N3k0ClapInst *inst = (const N3k0ClapInst *)p->plugin_data;
    if (!inst) return 4096u;
    uint32_t lat = __atomic_load_n(&inst->reported_lat, __ATOMIC_ACQUIRE);
    return lat > 0u ? lat : 4096u;
}
static const clap_plugin_latency_t kLatency = {lat_get};

static uint32_t par_count(const clap_plugin_t *p) { (void)p; return P_COUNT; }
static bool par_info(const clap_plugin_t *p, uint32_t idx, clap_param_info_t *info) {
    (void)p;
    if (idx >= P_COUNT || !info) return false;
    memset(info, 0, sizeof(*info));
    info->id = kParams[idx].id;
    info->flags = kParams[idx].flags;
    snprintf(info->name, sizeof(info->name), "%s", kParams[idx].name);
    info->min_value = kParams[idx].lo;
    info->max_value = kParams[idx].hi;
    info->default_value = kParams[idx].def;
    return true;
}
static bool par_get_val(const clap_plugin_t *p, clap_id id, double *out_v) {
    const N3k0ClapInst *inst = (const N3k0ClapInst *)p->plugin_data;
    if (!inst || id >= P_COUNT || !out_v) return false;
    *out_v = clap_load_f64(&inst->pvals_bits[id]);
    return true;
}
static int clap_ci_eq(const char *a, const char *b) {
    while (*a && *b) {
        unsigned char ca = (unsigned char)*a++;
        unsigned char cb = (unsigned char)*b++;
        if (ca >= 'A' && ca <= 'Z') ca = (unsigned char)(ca - 'A' + 'a');
        if (cb >= 'A' && cb <= 'Z') cb = (unsigned char)(cb - 'A' + 'a');
        if (ca != cb) return 0;
    }
    return *a == '\0' && *b == '\0';
}

static bool par_v2t(const clap_plugin_t *p, clap_id id, double v, char *buf, uint32_t cap) {
    (void)p;
    if (id >= P_COUNT || !buf || cap == 0 || !isfinite(v)) return false;
    if (v < kParams[id].lo) v = kParams[id].lo;
    if (v > kParams[id].hi) v = kParams[id].hi;
    switch (id) {
        case P_VOICE_MODE:
            snprintf(buf, cap, "%s", v >= 0.5 ? "Masculine" : "Feminine");
            return true;
        case P_PITCH_MODE:
            snprintf(buf, cap, "%s", v < 0.5 ? "Off (Singing)" : (v < 1.5 ? "Fixed Shift" : "Auto (Speech)"));
            return true;
        case P_BYPASS:
        case P_AUTO_FORMANT:
        case P_RELEARN:
            snprintf(buf, cap, "%s", v >= 0.5 ? "On" : "Off");
            return true;
        case P_FORMANT:
        case P_INTONATION:
        case P_FRIC:
            snprintf(buf, cap, "%.2fx", v);
            return true;
        case P_TARGET_HZ:
            snprintf(buf, cap, "%.0f Hz", v);
            return true;
        case P_PITCH_ST:
            snprintf(buf, cap, "%+.1f st", v);
            return true;
        case P_DENOISE:
        case P_WET:
        case P_WARP:
        case P_LIGHT:
        case P_BREATH:
        case P_HNM:
            snprintf(buf, cap, "%.0f%%", v * 100.0);
            return true;
        default:
            snprintf(buf, cap, "%.2f", v);
            return true;
    }
}
static bool par_t2v(const clap_plugin_t *p, clap_id id, const char *txt, double *out_v) {
    (void)p;
    if (id >= P_COUNT || !txt || !out_v) return false;
    while (*txt == ' ' || *txt == '\t') txt++;
    if (id == P_VOICE_MODE) {
        if (clap_ci_eq(txt, "feminine") || clap_ci_eq(txt, "fem")) { *out_v = 0.0; return true; }
        if (clap_ci_eq(txt, "masculine") || clap_ci_eq(txt, "masc")) { *out_v = 1.0; return true; }
    } else if (id == P_PITCH_MODE) {
        if (clap_ci_eq(txt, "off (singing)") || clap_ci_eq(txt, "off") || clap_ci_eq(txt, "singing")) { *out_v = 0.0; return true; }
        if (clap_ci_eq(txt, "fixed shift") || clap_ci_eq(txt, "fixed")) { *out_v = 1.0; return true; }
        if (clap_ci_eq(txt, "auto (speech)") || clap_ci_eq(txt, "auto")) { *out_v = 2.0; return true; }
    } else if (id == P_BYPASS || id == P_AUTO_FORMANT || id == P_RELEARN) {
        if (clap_ci_eq(txt, "off") || clap_ci_eq(txt, "false")) { *out_v = 0.0; return true; }
        if (clap_ci_eq(txt, "on") || clap_ci_eq(txt, "true")) { *out_v = 1.0; return true; }
    }
    char *end = NULL;
    double v = strtod(txt, &end);
    if (end == txt || !isfinite(v)) return false;
    if (*end == '%' && (id == P_DENOISE || id == P_WET || id == P_WARP || id == P_LIGHT || id == P_BREATH || id == P_HNM)) {
        v *= 0.01;
    }
    if (v < kParams[id].lo) v = kParams[id].lo;
    if (v > kParams[id].hi) v = kParams[id].hi;
    *out_v = v;
    return true;
}
static void par_flush(const clap_plugin_t *p, const clap_input_events_t *in, const clap_output_events_t *out) {
    (void)out;
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (!inst || !in || !in->size || !in->get) return;
    uint32_t n = in->size(in);
    for (uint32_t i = 0; i < n; i++) clap_apply_event_flush(inst, in->get(in, i));
}
static const clap_plugin_params_t kParamsExt = {par_count, par_info, par_get_val, par_v2t, par_t2v, par_flush};

/* CLAP 1.2 state extension (clap.state) */
typedef struct clap_istream {
    void *ctx;
    int64_t (*read)(const struct clap_istream *stream, void *buffer, uint64_t size);
} clap_istream_t;
typedef struct clap_ostream {
    void *ctx;
    int64_t (*write)(const struct clap_ostream *stream, const void *buffer, uint64_t size);
} clap_ostream_t;
typedef struct clap_plugin_state {
    bool (*save)(const clap_plugin_t *plugin, const clap_ostream_t *stream);
    bool (*load)(const clap_plugin_t *plugin, const clap_istream_t *stream);
} clap_plugin_state_t;

typedef struct {
    char magic[4];
    uint32_t version;
    uint32_t count;
    uint32_t reserved;
} N3k0ClapStateHeader;

typedef struct {
    uint32_t param_id;
    uint32_t reserved;
    double val;
} N3k0ClapStateEntry;

static bool state_write_all(const clap_ostream_t *s, const void *buf, size_t n) {
    const uint8_t *p = (const uint8_t *)buf;
    size_t done = 0;
    while (done < n) {
        int64_t wr = s->write(s, p + done, (uint64_t)(n - done));
        if (wr <= 0) return false;
        done += (size_t)wr;
    }
    return true;
}

static bool state_read_all(const clap_istream_t *s, void *buf, size_t n) {
    uint8_t *p = (uint8_t *)buf;
    size_t done = 0;
    while (done < n) {
        int64_t rd = s->read(s, p + done, (uint64_t)(n - done));
        if (rd <= 0) return false;
        done += (size_t)rd;
    }
    return true;
}

static bool st_save(const clap_plugin_t *p, const clap_ostream_t *stream) {
    const N3k0ClapInst *inst = (const N3k0ClapInst *)p->plugin_data;
    if (!inst || !stream || !stream->write) return false;
    N3k0ClapStateHeader hdr;
    memset(&hdr, 0, sizeof(hdr));
    memcpy(hdr.magic, "N3K0", 4);
    hdr.version = 2u;
    hdr.count = (uint32_t)P_COUNT;
    if (!state_write_all(stream, &hdr, sizeof(hdr))) return false;
    for (int i = 0; i < P_COUNT; i++) {
        N3k0ClapStateEntry e;
        e.param_id = (uint32_t)kParams[i].id;
        e.reserved = 0u;
        e.val = (i == P_RELEARN) ? 0.0 : clap_load_f64(&inst->pvals_bits[i]);
        if (!state_write_all(stream, &e, sizeof(e))) return false;
    }
    return true;
}

static bool st_load(const clap_plugin_t *p, const clap_istream_t *stream) {
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (!inst || !stream || !stream->read) return false;
    N3k0ClapStateHeader hdr;
    if (!state_read_all(stream, &hdr, sizeof(hdr))) return false;
    if (memcmp(hdr.magic, "N3K0", 4) != 0) return false;

    double next_vals[P_COUNT];
    for (int i = 0; i < P_COUNT; i++) next_vals[i] = kParams[i].def;

    if (hdr.version == 1u) {
        /* Backward-compatible v1 loader (fixed 8-param payload from v4.x/v5.0.0) */
        if (hdr.count != N3K0_CLAP_V1_P_COUNT) return false;
        double v1_vals[N3K0_CLAP_V1_P_COUNT];
        if (!state_read_all(stream, v1_vals, sizeof(v1_vals))) return false;
        for (uint32_t i = 0; i < N3K0_CLAP_V1_P_COUNT; i++) {
            double v = isfinite(v1_vals[i]) ? v1_vals[i] : kParams[i].def;
            if (v < kParams[i].lo) v = kParams[i].lo;
            if (v > kParams[i].hi) v = kParams[i].hi;
            next_vals[i] = v;
        }
    } else if (hdr.version == 2u) {
        /* Forward-compatible keyed v2 loader: skips unknown future IDs cleanly */
        if (hdr.count > 256u) return false;
        for (uint32_t i = 0; i < hdr.count; i++) {
            N3k0ClapStateEntry e;
            if (!state_read_all(stream, &e, sizeof(e))) return false;
            if (e.param_id < (uint32_t)P_COUNT) {
                double v = isfinite(e.val) ? e.val : kParams[e.param_id].def;
                if (v < kParams[e.param_id].lo) v = kParams[e.param_id].lo;
                if (v > kParams[e.param_id].hi) v = kParams[e.param_id].hi;
                next_vals[e.param_id] = (e.param_id == (uint32_t)P_RELEARN) ? 0.0 : v;
            }
        }
    } else {
        return false;
    }

    uint32_t mask = 0u;
    for (int i = 0; i < P_COUNT; i++) {
        clap_store_f64(&inst->pvals_bits[i], next_vals[i]);
        mask |= (1u << i);
    }
    __atomic_fetch_or(&inst->pvals_dirty_mask, mask, __ATOMIC_RELEASE);
    if (inst->host && inst->host->get_extension) {
        const clap_host_params_t *hp =
            (const clap_host_params_t *)inst->host->get_extension(inst->host, "clap.params");
        if (hp && hp->rescan) hp->rescan(inst->host, CLAP_PARAM_RESCAN_VALUES);
    }
    return true;
}
static const clap_plugin_state_t kStateExt = {st_save, st_load};

static bool plug_init(const clap_plugin_t *p) { (void)p; return true; }
static void plug_destroy(const clap_plugin_t *p) {
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (inst) {
        n3k0_dsp_destroy(inst->dsp);
        free(inst);
    }
}

static bool plug_activate(const clap_plugin_t *p, double sr, uint32_t min_f, uint32_t max_f) {
    (void)min_f; (void)max_f;
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (!inst || !isfinite(sr) || sr < 22050.0 || sr > 192000.0) return false;
    if (!inst->dsp) inst->dsp = n3k0_dsp_create(0);
    if (!inst->dsp) return false;

    inst->host_sr = sr;
    inst->resamp_active = (fabs(sr - 48000.0) > 1.0) ? 1 : 0;
    inst->rs_prefill_host = inst->resamp_active
                                ? (uint32_t)ceil(256.0 * sr / 48000.0) + 16u
                                : 256u;

    for (int i = 0; i < P_COUNT; i++) {
        if (i == P_RELEARN) continue;
        n3k0_dsp_set_param_id(inst->dsp, kParams[i].engine_param_id, clap_load_f64(&inst->pvals_bits[i]));
    }
    __atomic_store_n(&inst->pvals_dirty_mask, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&inst->relearn_pending, 0, __ATOMIC_RELEASE);
    n3k0_dsp_reset(inst->dsp);
    clap_reset_io_buffers(inst, 1);

    uint32_t prev_lat = __atomic_load_n(&inst->reported_lat, __ATOMIC_ACQUIRE);
    uint32_t new_lat = clap_calc_host_latency(inst);
    __atomic_store_n(&inst->reported_lat, new_lat, __ATOMIC_RELEASE);
    __atomic_store_n(&inst->restart_req_lat, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&inst->lat_dirty, 0, __ATOMIC_RELEASE);
    inst->is_active = 1;
    if (new_lat != prev_lat && inst->host && inst->host->get_extension) {
        const clap_host_latency_t *hl =
            (const clap_host_latency_t *)inst->host->get_extension(inst->host, "clap.latency");
        if (hl && hl->changed) hl->changed(inst->host);
    }
    return true;
}

static void plug_deactivate(const clap_plugin_t *p) {
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (inst) inst->is_active = 0;
}
static bool plug_start(const clap_plugin_t *p) { (void)p; return true; }
static void plug_stop(const clap_plugin_t *p) { (void)p; }

static void clap_check_latency_change_rt(N3k0ClapInst *inst) {
    uint32_t new_lat = clap_calc_host_latency(inst);
    if (new_lat != __atomic_load_n(&inst->reported_lat, __ATOMIC_RELAXED)) {
        if (__atomic_exchange_n(&inst->restart_req_lat, new_lat, __ATOMIC_ACQ_REL) != new_lat) {
            if (!__atomic_exchange_n(&inst->lat_dirty, 1, __ATOMIC_ACQ_REL) &&
                inst->host && inst->host->request_callback) {
                inst->host->request_callback(inst->host);
            }
        }
    } else {
        __atomic_store_n(&inst->restart_req_lat, 0u, __ATOMIC_RELEASE);
    }
}

static void plug_reset(const clap_plugin_t *p) {
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (!inst) return;
    if (inst->dsp) {
        (void)__atomic_exchange_n(&inst->pvals_dirty_mask, 0u, __ATOMIC_ACQ_REL);
        __atomic_store_n(&inst->relearn_pending, 0, __ATOMIC_RELEASE);
        for (int k = 0; k < P_COUNT; k++) {
            if (k == P_RELEARN) continue;
            n3k0_dsp_set_param_id_rt(inst->dsp, kParams[k].engine_param_id, clap_load_f64(&inst->pvals_bits[k]));
        }
        n3k0_dsp_reset(inst->dsp);
        clap_check_latency_change_rt(inst);
    }
    clap_reset_io_buffers(inst, 0);
}

static void clap_zero_outputs(const clap_process_t *proc) {
    if (!proc || proc->audio_outputs_count == 0 || !proc->audio_outputs) return;
    clap_audio_buffer_t *ob = &proc->audio_outputs[0];
    ob->constant_mask = 0u;
    if (proc->frames_count == 0) return;
    if (ob->data32) {
        for (uint32_t c = 0; c < ob->channel_count; c++) {
            if (ob->data32[c])
                memset(ob->data32[c], 0, (size_t)proc->frames_count * sizeof(float));
        }
    }
    if (ob->data64) {
        for (uint32_t c = 0; c < ob->channel_count; c++) {
            if (ob->data64[c])
                memset(ob->data64[c], 0, (size_t)proc->frames_count * sizeof(double));
        }
    }
}

static inline void clap_run_48k_sample(N3k0ClapInst *inst, float x48) {
    inst->in_fifo[inst->fill++] = x48;
    if (inst->fill >= 256) {
        n3k0_dsp_process_block(inst->dsp, inst->in_fifo, inst->out_fifo);
        inst->fill = 0;
        clap_check_latency_change_rt(inst);
        /* Push 256 output samples at 48 kHz into output resampler -> rs_out_fifo */
        for (int k = 0; k < 256; k++) {
            inst->rs_out.hist[inst->rs_out.wpos++ & CLAP_SINC_MASK] = inst->out_fifo[k];
            while (inst->rs_out.phase < 1.0) {
                float yh = clap_resamp_eval(&inst->rs_out);
                if (inst->rs_out_wpos - inst->rs_out_rpos < CLAP_OUT_FIFO_CAP) {
                    inst->rs_out_fifo[inst->rs_out_wpos++ & CLAP_OUT_FIFO_MASK] = yh;
                }
                inst->rs_out.phase += inst->rs_out.step;
            }
            inst->rs_out.phase -= 1.0;
        }
    }
}

static clap_process_status plug_process(const clap_plugin_t *p, const clap_process_t *proc) {
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (!inst || !inst->dsp || !proc) return CLAP_PROCESS_CONTINUE;

    uint32_t dmask = __atomic_exchange_n(&inst->pvals_dirty_mask, 0u, __ATOMIC_ACQ_REL);
    if (dmask) {
        for (int k = 0; k < P_COUNT; k++) {
            if (k == P_RELEARN) continue;
            if (dmask & (1u << k)) {
                n3k0_dsp_set_param_id_rt(inst->dsp, kParams[k].engine_param_id,
                                         clap_load_f64(&inst->pvals_bits[k]));
            }
        }
    }
    if (__atomic_exchange_n(&inst->relearn_pending, 0, __ATOMIC_ACQ_REL)) {
        n3k0_dsp_set_param_id_rt(inst->dsp, N3K0_PARAM_RELEARN, 1.0);
    }

    uint32_t nev = (proc->in_events && proc->in_events->size && proc->in_events->get)
                       ? proc->in_events->size(proc->in_events)
                       : 0u;
    uint32_t ev_idx = 0u;

    if (proc->audio_inputs_count == 0 || proc->audio_outputs_count == 0 ||
        !proc->audio_inputs || !proc->audio_outputs) {
        while (ev_idx < nev) clap_apply_event_rt(inst, proc->in_events->get(proc->in_events, ev_idx++));
        clap_zero_outputs(proc);
        return CLAP_PROCESS_CONTINUE;
    }
    const clap_audio_buffer_t *ib = &proc->audio_inputs[0];
    clap_audio_buffer_t *ob = &proc->audio_outputs[0];
    bool in_has32 = (ib->data32 != NULL && ib->channel_count > 0 && ib->data32[0] != NULL);
    bool in_has64 = (!in_has32 && ib->data64 != NULL && ib->channel_count > 0 && ib->data64[0] != NULL);
    bool out_has32 = (ob->data32 != NULL && ob->channel_count > 0 && ob->data32[0] != NULL);
    bool out_has64 = (!out_has32 && ob->data64 != NULL && ob->channel_count > 0 && ob->data64[0] != NULL);
    if ((!in_has32 && !in_has64) || (!out_has32 && !out_has64)) {
        while (ev_idx < nev) clap_apply_event_rt(inst, proc->in_events->get(proc->in_events, ev_idx++));
        clap_zero_outputs(proc);
        return CLAP_PROCESS_CONTINUE;
    }
    ob->constant_mask = 0u;
    const float *in32_0 = in_has32 ? ib->data32[0] : NULL;
    const float *in32_1 = (in_has32 && ib->channel_count > 1) ? ib->data32[1] : NULL;
    const double *in64_0 = in_has64 ? ib->data64[0] : NULL;
    const double *in64_1 = (in_has64 && ib->channel_count > 1) ? ib->data64[1] : NULL;
    float *out32_0 = out_has32 ? ob->data32[0] : NULL;
    float *out32_1 = (out_has32 && ob->channel_count > 1) ? ob->data32[1] : NULL;
    double *out64_0 = out_has64 ? ob->data64[0] : NULL;
    double *out64_1 = (out_has64 && ob->channel_count > 1) ? ob->data64[1] : NULL;

    if (!inst->resamp_active) {
        for (uint32_t i = 0; i < proc->frames_count; i++) {
            while (ev_idx < nev) {
                const clap_event_header_t *hdr = proc->in_events->get(proc->in_events, ev_idx);
                if (hdr && hdr->time > i) break;
                clap_apply_event_rt(inst, hdr);
                ev_idx++;
            }
            float x;
            if (in_has32) {
                float s0 = isfinite(in32_0[i]) ? in32_0[i] : 0.0f;
                x = in32_1 ? (0.5f * (s0 + (isfinite(in32_1[i]) ? in32_1[i] : 0.0f))) : s0;
            } else {
                double s0 = isfinite(in64_0[i]) ? in64_0[i] : 0.0;
                double xd = in64_1 ? (0.5 * (s0 + (isfinite(in64_1[i]) ? in64_1[i] : 0.0))) : s0;
                x = (float)xd;
            }
            float y = inst->out_fifo[inst->fill];
            inst->in_fifo[inst->fill++] = x;
            if (inst->fill >= 256) {
                n3k0_dsp_process_block(inst->dsp, inst->in_fifo, inst->out_fifo);
                inst->fill = 0;
                clap_check_latency_change_rt(inst);
            }
            if (out_has32) {
                out32_0[i] = y;
                if (out32_1) out32_1[i] = y;
            } else {
                out64_0[i] = (double)y;
                if (out64_1) out64_1[i] = (double)y;
            }
        }
    } else {
        for (uint32_t i = 0; i < proc->frames_count; i++) {
            while (ev_idx < nev) {
                const clap_event_header_t *hdr = proc->in_events->get(proc->in_events, ev_idx);
                if (hdr && hdr->time > i) break;
                clap_apply_event_rt(inst, hdr);
                ev_idx++;
            }
            float x;
            if (in_has32) {
                float s0 = isfinite(in32_0[i]) ? in32_0[i] : 0.0f;
                x = in32_1 ? (0.5f * (s0 + (isfinite(in32_1[i]) ? in32_1[i] : 0.0f))) : s0;
            } else {
                double s0 = isfinite(in64_0[i]) ? in64_0[i] : 0.0;
                double xd = in64_1 ? (0.5 * (s0 + (isfinite(in64_1[i]) ? in64_1[i] : 0.0))) : s0;
                x = (float)xd;
            }
            inst->rs_in.hist[inst->rs_in.wpos++ & CLAP_SINC_MASK] = x;
            while (inst->rs_in.phase < 1.0) {
                float x48 = clap_resamp_eval(&inst->rs_in);
                clap_run_48k_sample(inst, x48);
                inst->rs_in.phase += inst->rs_in.step;
            }
            inst->rs_in.phase -= 1.0;

            float y = 0.0f;
            if (inst->rs_out_rpos != inst->rs_out_wpos) {
                y = inst->rs_out_fifo[inst->rs_out_rpos++ & CLAP_OUT_FIFO_MASK];
            }
            if (!isfinite(y)) y = 0.0f;
            if (out_has32) {
                out32_0[i] = y;
                if (out32_1) out32_1[i] = y;
            } else {
                out64_0[i] = (double)y;
                if (out64_1) out64_1[i] = (double)y;
            }
        }
    }

    while (ev_idx < nev) clap_apply_event_rt(inst, proc->in_events->get(proc->in_events, ev_idx++));
    return CLAP_PROCESS_CONTINUE;
}

static const void *plug_ext(const clap_plugin_t *p, const char *id) {
    (void)p;
    if (!id) return NULL;
    if (strcmp(id, "clap.audio-ports") == 0) return &kAudioPorts;
    if (strcmp(id, "clap.latency") == 0) return &kLatency;
    if (strcmp(id, "clap.params") == 0) return &kParamsExt;
    if (strcmp(id, "clap.state") == 0) return &kStateExt;
    return NULL;
}

static void plug_main(const clap_plugin_t *p) {
    N3k0ClapInst *inst = (N3k0ClapInst *)p->plugin_data;
    if (!inst || !inst->host) return;
    if (__atomic_exchange_n(&inst->lat_dirty, 0, __ATOMIC_ACQ_REL)) {
        if (inst->is_active && inst->host->request_restart) {
            inst->host->request_restart(inst->host);
        }
    }
}

static uint32_t fac_count(const clap_plugin_factory_t *f) { (void)f; return 1; }
static const clap_plugin_descriptor_t *fac_desc(const clap_plugin_factory_t *f, uint32_t idx) {
    (void)f;
    return idx == 0 ? &kDesc : NULL;
}
static const clap_plugin_t *fac_create(const clap_plugin_factory_t *f, const clap_host_t *host, const char *id) {
    (void)f;
    if (!host || !id || strcmp(id, kDesc.id) != 0) return NULL;
    N3k0ClapInst *inst = (N3k0ClapInst *)calloc(1, sizeof(N3k0ClapInst));
    if (!inst) return NULL;
    inst->host = host;
    inst->host_sr = 48000.0;
    for (int i = 0; i < P_COUNT; i++) clap_store_f64(&inst->pvals_bits[i], kParams[i].def);
    inst->plugin.desc = &kDesc;
    inst->plugin.plugin_data = inst;
    inst->plugin.init = plug_init;
    inst->plugin.destroy = plug_destroy;
    inst->plugin.activate = plug_activate;
    inst->plugin.deactivate = plug_deactivate;
    inst->plugin.start_processing = plug_start;
    inst->plugin.stop_processing = plug_stop;
    inst->plugin.reset = plug_reset;
    inst->plugin.process = plug_process;
    inst->plugin.get_extension = plug_ext;
    inst->plugin.on_main_thread = plug_main;
    return &inst->plugin;
}
static const clap_plugin_factory_t kFactory = {fac_count, fac_desc, fac_create};

static bool entry_init(const char *path) { (void)path; return true; }
static void entry_deinit(void) {}
static const void *entry_get_factory(const char *id) {
    if (id && strcmp(id, "clap.plugin-factory") == 0) return &kFactory;
    return NULL;
}

CLAP_EXPORT const clap_plugin_entry_t clap_entry = {
    .clap_version = CLAP_VERSION_INIT,
    .init = entry_init,
    .deinit = entry_deinit,
    .get_factory = entry_get_factory,
};
