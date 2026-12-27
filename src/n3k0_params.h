/* ------------------------------------------------------------------ */
/* N3K0 Single Parameter & Core DSP Constants Source of Truth         */
/* Shared by C11 DSP core, N3k0Session, libn3k0dsp, CLAP, and Rust    */
/* FFI (zero key/range/default drift across frontends).               */
/* ------------------------------------------------------------------ */
#ifndef N3K0_PARAMS_H
#define N3K0_PARAMS_H

#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SAMPLE_RATE 48000
#define BLOCK_SIZE 256
#define FIFO_CAP 32768 /* power of two */
#define FIFO_MASK (FIFO_CAP - 1)
#define SF_VTHR 0.07       /* source-filter stage: cepstral peak (nepers) for "voiced" */
#define GATE_LOOKAHEAD 480 /* 10 ms */

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

enum { PITCH_OFF = 0, PITCH_FIXED = 1, PITCH_AUTO = 2 };
enum { MODE_FEM = 0, MODE_MASC = 1 };

/* Canonical X-macro parameter table:
 * X(ID, KEY, FIELD, KIND, DEFAULT, MIN, MAX)
 * KIND:
 *   0 = double
 *   1 = int (rounded & clamped)
 *   2 = bool (v >= 0.5)
 *   3 = rvc_chunk_ms (quantized 20 ms multiple in [80, 240])
 */
#define N3K0_PARAM_LIST(X)                                                                 \
    X(N3K0_PARAM_VOICE_MODE,     "voice_mode",     voice_mode,     1,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_FORMANT,        "formant",        formant,        0,   1.19,   0.70,  1.50)\
    X(N3K0_PARAM_PITCH_MODE,     "pitch_mode",     pitch_mode,     1,   2.0,    0.0,   2.0) \
    X(N3K0_PARAM_PITCH_ST,       "pitch_st",       pitch_st,       0,   6.0,  -12.0,  12.0) \
    X(N3K0_PARAM_TARGET_HZ,      "target_hz",      target_hz,      0, 185.0,   80.0, 400.0) \
    X(N3K0_PARAM_MAX_ST,         "max_st",         max_st,         0,   8.0,    0.0,  12.0) \
    X(N3K0_PARAM_BODY,           "body",           body_db,        0,  -3.0,  -12.0,   6.0) \
    X(N3K0_PARAM_EQ_PRES,        "eq_pres",        pres_db,        0,   1.5,  -12.0,  12.0) \
    X(N3K0_PARAM_EQ_SIB,         "eq_sib",         sib_db,         0,  -0.5,  -12.0,   6.0) \
    X(N3K0_PARAM_EQ_AIR,         "eq_air",         air_db,         0,   1.5,  -12.0,  12.0) \
    X(N3K0_PARAM_INPUT_GAIN,     "input_gain",     input_gain_db,  0,   0.0,  -24.0,  24.0) \
    X(N3K0_PARAM_MAKEUP,         "makeup",         makeup_db,      0,   0.0,  -24.0,  24.0) \
    X(N3K0_PARAM_GATE,           "gate",           gate_db,        0, -55.0,  -90.0, -10.0) \
    X(N3K0_PARAM_COMP,           "comp",           comp,           0,   0.28,   0.0,   1.0) \
    X(N3K0_PARAM_WET,            "wet",            wet,            0,   1.0,    0.0,   1.0) \
    X(N3K0_PARAM_MON_GAIN,       "mon_gain",       mon_gain_db,    0,  -8.0,  -60.0,  12.0) \
    X(N3K0_PARAM_BYPASS,         "bypass",         bypass,         2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_MUTE,           "mute",           mute,           2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_MON_ENABLE,     "mon_enable",     mon_enable,     2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_AUTO_FORMANT,   "auto_formant",   auto_formant,   2,   1.0,    0.0,   1.0) \
    X(N3K0_PARAM_AUTO_GATE,      "auto_gate",      auto_gate,      2,   1.0,    0.0,   1.0) \
    X(N3K0_PARAM_AUTO_LEVEL,     "auto_level",     auto_level,     2,   1.0,    0.0,   1.0) \
    X(N3K0_PARAM_INTONATION,     "intonation",     intonation,     0,   1.25,   0.5,   2.0) \
    X(N3K0_PARAM_WARP,           "warp",           warp,           0,   0.50,   0.0,   1.5) \
    X(N3K0_PARAM_LIGHT,          "light",          light,          0,   0.30,   0.0,   1.0) \
    X(N3K0_PARAM_BREATH,         "breath",         breath,         0,   0.30,   0.0,   1.0) \
    X(N3K0_PARAM_FRIC,           "fric",           fric,           0,   1.00,   0.75,  1.25)\
    X(N3K0_PARAM_NEURAL_POLISH,  "neural_polish",  neural_polish,  2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_DENOISE,        "denoise",        denoise,        0,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_DENOISE_MODE,   "denoise_mode",   denoise_mode,   1,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_HNM,            "hnm",            hnm,            0,   1.0,    0.0,   1.0) \
    X(N3K0_PARAM_SPECTRUM,       "spectrum",       spec_enable,    2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_AUTO_CEP,       "auto_cep",       auto_cep,       2,   1.0,    0.0,   1.0) \
    X(N3K0_PARAM_RVC_ENABLE,     "rvc_enable",     rvc_enable,     2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_RVC_PITCH_ST,   "rvc_pitch_st",   rvc_pitch_st,   0,   0.0,  -24.0,  24.0) \
    X(N3K0_PARAM_RVC_PROTECT,    "rvc_protect",    rvc_protect,    0,   0.33,   0.0,   0.5) \
    X(N3K0_PARAM_RVC_INDEX_RATE, "rvc_index_rate", rvc_index_rate, 0,   0.35,   0.0,   1.0) \
    X(N3K0_PARAM_RVC_RMS_MIX,    "rvc_rms_mix",    rvc_rms_mix,    0,   0.25,   0.0,   1.0) \
    X(N3K0_PARAM_RVC_CHUNK_MS,   "rvc_chunk_ms",   rvc_chunk_ms,   3, 160.0,   80.0, 240.0) \
    X(N3K0_PARAM_RVC_EP,         "rvc_ep",         rvc_ep,         1,   0.0,    0.0,   2.0) \
    X(N3K0_PARAM_RVC_SID,        "rvc_sid",        rvc_sid,        1,   0.0,    0.0,  63.0) \
    X(N3K0_PARAM_RVC_AUTO_PITCH, "rvc_auto_pitch", rvc_auto_pitch, 2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_RVC_MORPH,      "rvc_morph",      rvc_morph,      0,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_MEANVC_ENABLE,  "meanvc_enable",  meanvc_enable,  2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_MEANVC_PRESET,  "meanvc_preset",  meanvc_preset,  1,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_MEANVC_STEPS,   "meanvc_steps",   meanvc_steps,   1,   2.0,    2.0,   4.0) \
    X(N3K0_PARAM_MEANVC_MORPH,   "meanvc_morph",   meanvc_morph,   0,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_PCNSF_ENABLE,   "pcnsf_enable",   pcnsf_enable,   2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_SEEDVC_ENABLE,  "seedvc_enable",  seedvc_enable,  2,   0.0,    0.0,   1.0) \
    X(N3K0_PARAM_SEEDVC_STEPS,   "seedvc_steps",   seedvc_steps,   1,   6.0,    4.0,  16.0) \
    X(N3K0_PARAM_SEEDVC_CFG,     "seedvc_cfg",     seedvc_cfg,     0,   0.7,    0.0,   1.0) \
    X(N3K0_PARAM_SEEDVC_CHUNK_MS,"seedvc_chunk_ms",seedvc_chunk_ms,1, 320.0,  200.0, 600.0)

typedef enum {
#define N3K0_X_ENUM(id, key, field, kind, def, lo, hi) id,
    N3K0_PARAM_LIST(N3K0_X_ENUM)
#undef N3K0_X_ENUM
    N3K0_PARAM_RELEARN,
    N3K0_PARAM_COUNT
} N3k0ParamId;

typedef struct {
    int id;
    double val;
} N3k0ParamKv;

typedef struct {
    int voice_mode;      /* MODE_FEM (0) or MODE_MASC (1) */
    double formant;      /* absolute formant ratio (1.0 = unchanged) */
    int pitch_mode;      /* PITCH_OFF / PITCH_FIXED / PITCH_AUTO */
    double pitch_st;     /* fixed pitch shift in semitones */
    double target_hz;    /* auto mode: target average speaking pitch */
    double max_st;       /* auto mode: max upward shift */
    double body_db;      /* low shelf 180 Hz */
    double pres_db;      /* presence 3 kHz */
    double sib_db;       /* 7 kHz */
    double air_db;       /* high shelf 9.5 kHz */
    double input_gain_db, makeup_db, gate_db, comp, wet, mon_gain_db;
    int bypass, mute, mon_enable;
    int auto_formant;    /* adapt timbre shift to speaker's measured VTL */
    int auto_gate;       /* gate threshold follows measured noise floor */
    int auto_level;      /* slow output leveller */
    double intonation;   /* pitch-contour expansion around speaker's mean */
    double warp;         /* 0..1 non-uniform (Fant) formant warp */
    double light;        /* 0..1 lighter vocal weight: adaptive H1 emphasis */
    double breath;       /* 0..1 pulse-synchronous aspiration noise */
    double fric;         /* fricative (s/sh) spectral lift ratio, 1 = off */
    int neural_polish;   /* 1 = hybrid DSP + FlashSR neural HF polish */
    double denoise;      /* 0..1 pre-PSOLA spectral/neural denoiser strength */
    int denoise_mode;    /* 0 = Bark Pure-DSP (5.3 ms), 1 = Neural GTCRN */
    double hnm;          /* 0..1 Harmonic+Noise split blend before TD-PSOLA */
    int spec_enable;     /* 1 = compute 32-band live pre/post Bark spectrum */
    int auto_cep;        /* 1 = auto-switch to Cepstral when pitch shift ~ 0 st */
    int rvc_enable;      /* 1 = use loaded RVC v2 Persona voice model */
    double rvc_pitch_st; /* -24..+24 st manual pitch shift */
    double rvc_protect;  /* 0.0..0.5 unvoiced consonant protection */
    double rvc_index_rate;/* 0.0..1.0 feature index blend */
    double rvc_rms_mix;  /* 0.0..1.0 loudness envelope matching */
    int rvc_chunk_ms;    /* 80..240 ms streaming chunk size */
    int rvc_ep;          /* 0=Auto, 1=CPU, 2=GPU */
    int rvc_sid;         /* speaker ID 0..63 */
    int rvc_auto_pitch;  /* 1 = auto-shift toward target_hz */
    double rvc_morph;    /* 0.0..1.0 optional dual-voice Persona morph blend */
    int meanvc_enable;   /* 1 = use loaded MeanVC2 zero-shot streaming voice conversion */
    int meanvc_preset;   /* 0 = 120ms quality, 1 = 40ms low-latency */
    int meanvc_steps;    /* 2..4 mean-flow ODE steps (default 2) */
    double meanvc_morph; /* 0.0..1.0 instant dual-reference speaker-embedding morph */
    int pcnsf_enable;    /* 1 = use PC-NSF-HiFiGAN 44.1 kHz neural source-filter in Hybrid mode */
    int seedvc_enable;   /* 1 = use Seed-VC v2 ultra-natural zero-shot streaming voice conversion */
    int seedvc_steps;    /* 4..16 cosine-Euler diffusion steps (default 6) */
    double seedvc_cfg;   /* 0.0..1.0 similarity CFG guidance rate (default 0.7) */
    int seedvc_chunk_ms; /* 200..600 ms streaming chunk size (default 320) */
} Params;

static inline double clampd(double v, double lo, double hi) {
    if (!isfinite(v)) return lo;
    return v < lo ? lo : (v > hi ? hi : v);
}

static inline int n3k0_quantize_rvc_chunk_ms(int ms) {
    if (ms < 80) ms = 80;
    if (ms > 240) ms = 240;
    ms = ((ms + 10) / 20) * 20;
    if (ms < 80) ms = 80;
    if (ms > 240) ms = 240;
    return ms;
}

static inline Params n3k0_params_default(void) {
    Params p;
    memset(&p, 0, sizeof(p));
#define N3K0_X_DEF(id, key, field, kind, def, lo, hi) \
    p.field = ((kind) == 0) ? (def) : ((kind) == 3 ? n3k0_quantize_rvc_chunk_ms((int)(def)) : (int)(def));
    N3K0_PARAM_LIST(N3K0_X_DEF)
#undef N3K0_X_DEF
    return p;
}

/* C11-valid relaxed atomic word-copy helpers for wait-free seqlocks */
static inline void n3k0_seqlock_write_words(uint32_t *dst_words, const void *src, size_t nbytes) {
    size_t nw = (nbytes + 3u) / 4u;
    const unsigned char *s = (const unsigned char *)src;
    for (size_t i = 0; i < nw; i++) {
        uint32_t w = 0u;
        size_t off = i * 4u;
        size_t rem = nbytes - off;
        memcpy(&w, s + off, rem < 4u ? rem : 4u);
        __atomic_store_n(&dst_words[i], w, __ATOMIC_RELAXED);
    }
}

static inline void n3k0_seqlock_read_words(void *dst, const uint32_t *src_words, size_t nbytes) {
    size_t nw = (nbytes + 3u) / 4u;
    unsigned char *d = (unsigned char *)dst;
    for (size_t i = 0; i < nw; i++) {
        uint32_t w = __atomic_load_n(&src_words[i], __ATOMIC_RELAXED);
        size_t off = i * 4u;
        size_t rem = nbytes - off;
        memcpy(d + off, &w, rem < 4u ? rem : 4u);
    }
}

static inline float n3k0_load_f32_bits(const uint32_t *slot) {
    uint32_t b = __atomic_load_n(slot, __ATOMIC_ACQUIRE);
    float v;
    memcpy(&v, &b, sizeof(v));
    return v;
}

static inline void n3k0_store_f32_bits(uint32_t *slot, float v) {
    uint32_t b;
    memcpy(&b, &v, sizeof(v));
    __atomic_store_n(slot, b, __ATOMIC_RELEASE);
}

int n3k0_param_id_from_key(const char *key);
int n3k0_apply_param_id(Params *p, int *relearn_flag, int id, double v);
int n3k0_apply_param_key(Params *p, int *relearn_flag, const char *key, double v);

#ifdef __cplusplus
}
#endif

#endif /* N3K0_PARAMS_H */
