/*
 * N3K0 Live Voice Changer - realtime DSP engine
 *
 * Signal flow (mono, 48 kHz, 256-sample blocks):
 *
 *   mic -> input gain -> 80 Hz 4th-order HPF -+-> pitch tracker (shared Viterbi histogram) -> speaker's avg pitch
 *                                             +-> timbre tracker (LPC F3/F4 VTL @ 16 kHz)  -> auto formant ratio
 *                                             +-> noise-floor tracker           -> auto gate threshold
 *                                             +-> SPEECH (auto / fixed pitch): PSOLA engine - NCCF + fixed-lag Viterbi
 *                                             |     pitch, pitch-synchronous grains re-spaced to the new period and
 *                                             |     read F x faster (formants), rise-biased intonation per period
 *                                             +-> SINGING (pitch off): single-pass True-Envelope Minimum-Phase
 *                                             |     Cepstral Shifter (2048-pt std / 1024-pt low-latency,
 *                                             |     phase-exact, zero RubberBand)
 *                                             +-> delayed dry (identity bypass, wet/dry, A/B bypass)
 *   speech path -> Source-Filter STFT (non-uniform Fant warp, adaptive H1 weight, pulse-synchronous
 *            breathiness, fricative lift)
 *   speech/singing -> tone EQ -> soft optical compressor -> leveller
 *         -> look-ahead expander/gate -> wet/dry + bypass -> -0.5 dBFS soft limiter
 *         -> virtual sink (+ optional monitor)
 *
 * Control protocol on stdin (one command per line):
 *   set <key> <value>
 *   quit
 * Telemetry on stdout (key=value pairs):
 *   METER in= out= peak= gate= f0= f0est= st= pready= pprog= formant= timbre= tprog= gthr= noise= lvl= ct= h1=
 *         lat= (end-to-end estimate, ms) bk= (0 Cepstral singing, 1 PSOLA speech)
 * Status on stderr:
 *   READY latency_ms=<ms> mode=<standard|short>     WARN <msg>     ERROR <msg>
 *
 * Offline test mode (mono float32 raw files @ 48 kHz):
 *   voicechanger_engine --offline in.f32 out.f32 [--set key=value ...] [--set-at SECONDS:key=value ...]
 *                       [--dump-f0 track.txt]
 */
#ifndef _WIN32
#define _GNU_SOURCE
#include <dlfcn.h>
#include <poll.h>
#ifdef __linux__
#include <sys/prctl.h>
#endif
#include <unistd.h>
#else
#include <ctype.h>
#include <windows.h>
#ifndef N3K0_ENGINE_AS_LIB
#include <shellapi.h>
#endif
#endif
#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#if defined(_WIN32) && !defined(N3K0_ENGINE_AS_LIB)
#define MINIAUDIO_IMPLEMENTATION
#define MA_NO_ENCODING
#define MA_NO_DECODING
#define MA_NO_GENERATION
#define MA_NO_NODE_GRAPH
#define MA_NO_RESOURCE_MANAGER
#define MA_NO_ENGINE
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wunused-parameter"
#include "miniaudio.h"
#pragma GCC diagnostic pop
#ifdef N3K0_HAVE_AEC
#include "aec_win.h"
#endif
#endif

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

#include "src/dsp_math.h"
#include "neural_polish.h"
#include "src/rvc_engine.h"
#include "src/gtcrn_denoise.h"
#ifndef N3K0_ENGINE_AS_LIB
#include "src/rt_ring.h"
#ifndef _WIN32
#include "src/linux_audio.h"
#endif
#endif

#define SAMPLE_RATE 48000
#define BLOCK_SIZE 256
#define FIFO_CAP 32768 /* power of two */
#define FIFO_MASK (FIFO_CAP - 1)
#define SF_VTHR 0.07         /* source-filter stage: cepstral peak (nepers) for "voiced" */
#define GATE_LOOKAHEAD 480   /* 10 ms */

#ifdef N3K0_ENGINE_AS_LIB
/* C11-valid relaxed atomic word-copy helpers for wait-free seqlocks (zero strict-aliasing or data-race UB). */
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
#endif

/* ------------------------------------------------------------------ */
/* Biquads (RBJ cookbook, double precision, TDF-II)                    */
/* ------------------------------------------------------------------ */
typedef struct {
    double b0, b1, b2, a1, a2, z1, z2;
} Biquad;

static void bq_set(Biquad *b, double b0, double b1, double b2, double a0, double a1, double a2) {
    b->b0 = b0 / a0;
    b->b1 = b1 / a0;
    b->b2 = b2 / a0;
    b->a1 = a1 / a0;
    b->a2 = a2 / a0;
}
static void bq_lowpass_sr(Biquad *b, double fc, double q, double sr) {
    double w = 2.0 * M_PI * fc / sr, c = cos(w), al = sin(w) / (2.0 * q);
    bq_set(b, (1 - c) / 2, 1 - c, (1 - c) / 2, 1 + al, -2 * c, 1 - al);
}
static inline double bq_run(Biquad *b, double x) {
    double y = b->b0 * x + b->z1;
    double z1 = b->b1 * x - b->a1 * y + b->z2;
    double z2 = b->b2 * x - b->a2 * y;
    b->z1 = fabs(z1) < 1e-20 ? 0.0 : z1;
    b->z2 = fabs(z2) < 1e-20 ? 0.0 : z2;
    return fabs(y) < 1e-20 ? 0.0 : y;
}

/* ------------------------------------------------------------------ */
/* FIFOs                                                               */
/* ------------------------------------------------------------------ */
typedef struct {
    float d[FIFO_CAP];
    unsigned head, count;
    unsigned owed; /* samples to drop once data arrives (after an underflow) */
    unsigned underflows;
} Fifo;

static void fifo_push(Fifo *f, float v) {
    if (f->owed > 0) { /* compensate for an earlier underflow to keep alignment */
        f->owed--;
        return;
    }
    if (f->count >= FIFO_CAP) return;
    f->d[(f->head + f->count) & FIFO_MASK] = v;
    f->count++;
}
static float fifo_pop(Fifo *f) {
    if (f->count == 0) {
        f->owed++;
        f->underflows++;
        return 0.0f;
    }
    float v = f->d[f->head];
    f->head = (f->head + 1) & FIFO_MASK;
    f->count--;
    return v;
}

typedef struct {
    uint8_t d[FIFO_CAP];
    unsigned head, count;
} FlagFifo;

/* ------------------------------------------------------------------ */
/* Parameters (shared with control thread)                             */
/* ------------------------------------------------------------------ */
enum { PITCH_OFF = 0, PITCH_FIXED = 1, PITCH_AUTO = 2 };
enum { MODE_FEM = 0, MODE_MASC = 1 };

typedef struct {
    int voice_mode;     /* MODE_FEM (0) or MODE_MASC (1) */
    double formant;     /* absolute formant ratio (1.0 = unchanged) */
    int pitch_mode;     /* PITCH_OFF / PITCH_FIXED / PITCH_AUTO */
    double pitch_st;    /* fixed pitch shift in semitones */
    double target_hz;   /* auto mode: target average speaking pitch */
    double max_st;      /* auto mode: max upward shift */
    double body_db;     /* low shelf 180 Hz */
    double pres_db;     /* presence 3 kHz */
    double sib_db;      /* 7 kHz */
    double air_db;      /* high shelf 9.5 kHz */
    double input_gain_db, makeup_db, gate_db, comp, wet, mon_gain_db;
    int bypass, mute, mon_enable;
    int auto_formant; /* adapt timbre shift to the speaker's measured vocal-tract resonances */
    int auto_gate;    /* gate threshold follows the measured noise floor */
    int auto_level;   /* slow output leveller (keeps loud/quiet speakers consistent) */
    double intonation; /* pitch-contour expansion around the speaker's mean (1 = unchanged) */
    double warp;       /* 0..1 non-uniform (Fant) formant warp on top of the uniform ratio */
    double light;      /* 0..1 lighter vocal weight: adaptive H1 emphasis */
    double breath;     /* 0..1 pulse-synchronous aspiration noise */
    double fric;       /* fricative (s/sh) spectral lift ratio, 1 = off */
    int neural_polish; /* 1 = hybrid DSP + FlashSR neural HF polish (toggleable) */
    double denoise;    /* 0..1 pre-PSOLA spectral/neural denoiser strength (0 = zero-latency off) */
    int denoise_mode;  /* 0 = Bark Pure-DSP (5.3 ms), 1 = Neural Studio GTCRN (27.2 ms) */
    double hnm;        /* 0..1 Harmonic+Noise split blend before TD-PSOLA (default 1.0) */
    int spec_enable;   /* 1 = emit 32-band live pre/post Bark spectrum lines */
    int auto_cep;      /* 1 = auto-switch to phase-exact Cepstral when pitch shift ~ 0 st */
    /* RVC v2 ONNX Persona Mode (separate optional neural tab) */
    int rvc_enable;       /* 1 = use loaded RVC v2 Persona voice model instead of Pure DSP */
    double rvc_pitch_st;  /* -24..+24 st manual pitch shift */
    double rvc_protect;   /* 0.0..0.5 unvoiced consonant protection */
    double rvc_index_rate;/* 0.0..1.0 feature index blend */
    double rvc_rms_mix;   /* 0.0..1.0 loudness envelope matching */
    int rvc_chunk_ms;     /* 80..240 ms streaming chunk size */
    int rvc_ep;           /* 0=Auto, 1=CPU, 2=GPU */
    int rvc_sid;          /* speaker ID 0..63 */
    int rvc_auto_pitch;   /* 1 = auto-shift toward target_hz using speaker profile */
    double rvc_morph;     /* 0.0..1.0 optional dual-voice Persona morph blend */
} Params;

#ifndef N3K0_ENGINE_AS_LIB
static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static int g_rvc_cmd = 0; /* 0=none, 1=load, 2=unload */
static char g_rvc_voice[1024];
static char g_rvc_voice2[1024];
static char g_rvc_vec[1024];
static char g_rvc_fcpe[1024];
static char g_rvc_index[1024];
#endif
#ifdef N3K0_ENGINE_NO_MAIN
static const Params g_p_defaults = {
    .voice_mode = MODE_FEM,
    .formant = 1.19,
    .pitch_mode = PITCH_AUTO,
    .pitch_st = 6.0,
    .target_hz = 185.0,
    .max_st = 8.0,
    .body_db = -3.0,
    .pres_db = 1.5,
    .sib_db = -0.5,
    .air_db = 1.5,
    .input_gain_db = 0.0,
    .makeup_db = 0.0,
    .gate_db = -55.0,
    .comp = 0.28,
    .wet = 1.0,
    .mon_gain_db = -8.0,
    .bypass = 0,
    .mute = 0,
    .mon_enable = 0,
    .auto_formant = 1,
    .auto_gate = 1,
    .auto_level = 1,
    .intonation = 1.25,
    .warp = 0.50,
    .light = 0.30,
    .breath = 0.30,
    .fric = 1.00,
    .neural_polish = 0,
    .denoise = 0.0,
    .denoise_mode = 0,
    .hnm = 1.0,
    .spec_enable = 0,
    .auto_cep = 0,
    .rvc_enable = 0,
    .rvc_pitch_st = 0.0,
    .rvc_protect = 0.33,
    .rvc_index_rate = 0.35,
    .rvc_rms_mix = 0.25,
    .rvc_chunk_ms = 160,
    .rvc_ep = N3K0_EP_AUTO,
    .rvc_sid = 0,
    .rvc_auto_pitch = 0,
    .rvc_morph = 0.0,
};
#endif
static Params g_p = {
    .voice_mode = MODE_FEM,
    .formant = 1.19,
    .pitch_mode = PITCH_AUTO,
    .pitch_st = 6.0,
    .target_hz = 185.0,
    .max_st = 8.0,
    .body_db = -3.0,
    .pres_db = 1.5,
    .sib_db = -0.5,
    .air_db = 1.5,
    .input_gain_db = 0.0,
    .makeup_db = 0.0,
    .gate_db = -55.0,
    .comp = 0.28,
    .wet = 1.0,
    .mon_gain_db = -8.0,
    .bypass = 0,
    .mute = 0,
    .mon_enable = 0,
    .auto_formant = 1,
    .auto_gate = 1,
    .auto_level = 1,
    .intonation = 1.25,
    .warp = 0.50,
    .light = 0.30,
    .breath = 0.30,
    .fric = 1.00,
    .neural_polish = 0,
    .denoise = 0.0,
    .denoise_mode = 0,
    .hnm = 1.0,
    .spec_enable = 0,
    .auto_cep = 0,
    .rvc_enable = 0,
    .rvc_pitch_st = 0.0,
    .rvc_protect = 0.33,
    .rvc_index_rate = 0.35,
    .rvc_rms_mix = 0.25,
    .rvc_chunk_ms = 160,
    .rvc_ep = N3K0_EP_AUTO,
    .rvc_sid = 0,
    .rvc_auto_pitch = 0,
    .rvc_morph = 0.0,
};
#ifndef N3K0_ENGINE_AS_LIB
static int g_dirty = 1;
static int g_relearn = 0;
static int g_np_force_pipe = 0;
#endif
#ifndef N3K0_ENGINE_NO_MAIN
static int g_offline = 0;
#endif
static volatile sig_atomic_t g_running = 1;

static double clampd(double v, double lo, double hi) {
    if (!isfinite(v)) return lo;
    return v < lo ? lo : (v > hi ? hi : v);
}

static int apply_param_locked(Params *p, int *relearn_flag, const char *key, double v) {
    if (!isfinite(v)) return 0;
    int matched = 1;
    if (!strcmp(key, "voice_mode")) p->voice_mode = (int)clampd(floor(v + 0.5), 0, 1);
    else if (!strcmp(key, "formant")) p->formant = clampd(v, 0.7, 1.5);
    else if (!strcmp(key, "pitch_mode")) p->pitch_mode = (int)clampd(floor(v + 0.5), 0, 2);
    else if (!strcmp(key, "pitch_st")) p->pitch_st = clampd(v, -12.0, 12.0);
    else if (!strcmp(key, "target_hz")) p->target_hz = clampd(v, 80.0, 400.0);
    else if (!strcmp(key, "max_st")) p->max_st = clampd(v, 0.0, 12.0);
    else if (!strcmp(key, "body")) p->body_db = clampd(v, -12.0, 6.0);
    else if (!strcmp(key, "eq_pres")) p->pres_db = clampd(v, -12.0, 12.0);
    else if (!strcmp(key, "eq_sib")) p->sib_db = clampd(v, -12.0, 6.0);
    else if (!strcmp(key, "eq_air")) p->air_db = clampd(v, -12.0, 12.0);
    else if (!strcmp(key, "input_gain")) p->input_gain_db = clampd(v, -24.0, 24.0);
    else if (!strcmp(key, "makeup")) p->makeup_db = clampd(v, -24.0, 24.0);
    else if (!strcmp(key, "gate")) p->gate_db = clampd(v, -90.0, -10.0);
    else if (!strcmp(key, "comp")) p->comp = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "wet")) p->wet = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "bypass")) p->bypass = v >= 0.5;
    else if (!strcmp(key, "mute")) p->mute = v >= 0.5;
    else if (!strcmp(key, "mon_enable")) p->mon_enable = v >= 0.5;
    else if (!strcmp(key, "mon_gain")) p->mon_gain_db = clampd(v, -60.0, 12.0);
    else if (!strcmp(key, "auto_formant")) p->auto_formant = v >= 0.5;
    else if (!strcmp(key, "auto_gate")) p->auto_gate = v >= 0.5;
    else if (!strcmp(key, "auto_level")) p->auto_level = v >= 0.5;
    else if (!strcmp(key, "intonation")) p->intonation = clampd(v, 0.5, 2.0);
    else if (!strcmp(key, "warp")) p->warp = clampd(v, 0.0, 1.5);
    else if (!strcmp(key, "light")) p->light = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "breath")) p->breath = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "fric")) p->fric = clampd(v, 0.75, 1.25);
    else if (!strcmp(key, "neural_polish")) p->neural_polish = v >= 0.5;
    else if (!strcmp(key, "denoise")) p->denoise = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "denoise_mode")) p->denoise_mode = (int)clampd(floor(v + 0.5), 0, 1);
    else if (!strcmp(key, "hnm")) p->hnm = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "spectrum")) p->spec_enable = v >= 0.5;
    else if (!strcmp(key, "auto_cep")) p->auto_cep = v >= 0.5;
    else if (!strcmp(key, "rvc_enable")) p->rvc_enable = v >= 0.5;
    else if (!strcmp(key, "rvc_pitch_st")) p->rvc_pitch_st = clampd(v, -24.0, 24.0);
    else if (!strcmp(key, "rvc_protect")) p->rvc_protect = clampd(v, 0.0, 0.5);
    else if (!strcmp(key, "rvc_index_rate")) p->rvc_index_rate = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "rvc_rms_mix")) p->rvc_rms_mix = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "rvc_chunk_ms"))
        p->rvc_chunk_ms = rvc_quantize_chunk_ms((int)clampd(floor(v + 0.5), RVC_MIN_CHUNK_MS, RVC_MAX_CHUNK_MS));
    else if (!strcmp(key, "rvc_ep")) p->rvc_ep = (int)clampd(floor(v + 0.5), 0, 2);
    else if (!strcmp(key, "rvc_sid")) p->rvc_sid = (int)clampd(floor(v + 0.5), 0, 63);
    else if (!strcmp(key, "rvc_auto_pitch")) p->rvc_auto_pitch = v >= 0.5;
    else if (!strcmp(key, "rvc_morph")) p->rvc_morph = clampd(v, 0.0, 1.0);
    else if (!strcmp(key, "relearn")) { if (v >= 0.5 && relearn_flag) *relearn_flag = 1; }
    else matched = 0;
    return matched;
}

#ifndef N3K0_ENGINE_AS_LIB
static int apply_param(const char *key, double v) {
    pthread_mutex_lock(&g_lock);
    int matched = apply_param_locked(&g_p, &g_relearn, key, v);
    if (matched) g_dirty = 1;
    pthread_mutex_unlock(&g_lock);
    return matched;
}

#ifndef N3K0_ENGINE_NO_MAIN
static int apply_kv_locked(const char *kv) {
    char key[64];
    const char *eq = strchr(kv, '=');
    if (!eq || eq == kv || (size_t)(eq - kv) >= sizeof(key)) return -1;
    memcpy(key, kv, (size_t)(eq - kv));
    key[eq - kv] = '\0';
    char *end = NULL;
    double val = strtod(eq + 1, &end);
    if (end == eq + 1 || *end != '\0' || !isfinite(val)) return -1;
    int ok = apply_param_locked(&g_p, &g_relearn, key, val);
    if (ok) g_dirty = 1;
    return ok ? 0 : -1;
}

static int apply_kv(const char *kv) {
    pthread_mutex_lock(&g_lock);
    int rc = apply_kv_locked(kv);
    pthread_mutex_unlock(&g_lock);
    return rc;
}
#endif

static FILE *fopen_utf8(const char *path, const char *mode) {
#ifdef _WIN32
    wchar_t wpath[4096], wmode[16];
    int wp = MultiByteToWideChar(CP_UTF8, 0, path, -1, wpath, 4096);
    int wm = MultiByteToWideChar(CP_UTF8, 0, mode, -1, wmode, 16);
    if (wp > 0 && wm > 0) return _wfopen(wpath, wmode);
#endif
    return fopen(path, mode);
}

/* Cross-platform async 48 kHz mono 16-bit PCM WAV recorders (wet + sample-aligned dry).
 * Real-time audio thread only pushes into an in-memory 64K SPSC ring (1.36 s); a dedicated
 * background writer thread handles all fwrite()/fseek()/fclose() disk I/O with zero RT stalls! */
#define WAV_RING_CAP 65536
#define WAV_RING_MASK (WAV_RING_CAP - 1)

typedef struct {
    FILE *fp;
    uint32_t data_bytes;
    int bit; /* 1 = wet, 2 = dry in g_wav_active_mask */
    int16_t ring[WAV_RING_CAP];
    uint32_t rpos; /* atomic consumer index */
    uint32_t wpos; /* atomic producer index */
    pthread_mutex_t lock;
    pthread_cond_t cv;
    int cv_inited;
    pthread_t th;
    int th_started;
    int stop_th;
} WavRec;

static WavRec g_wav_wet = {.bit = 1, .lock = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER};
static WavRec g_wav_dry = {.bit = 2, .lock = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER};
static int g_wav_active_mask = 0; /* atomic bitmask: bit 0 = wet, bit 1 = dry (synchronized pair start/stop) */
static int g_wav_pushing = 0;     /* atomic Dekker in-flight audio-thread counter */

static void wav_put_u32(unsigned char *p, uint32_t v) {
    p[0] = (unsigned char)(v & 0xFF);
    p[1] = (unsigned char)((v >> 8) & 0xFF);
    p[2] = (unsigned char)((v >> 16) & 0xFF);
    p[3] = (unsigned char)((v >> 24) & 0xFF);
}

static void wav_put_u16(unsigned char *p, uint16_t v) {
    p[0] = (unsigned char)(v & 0xFF);
    p[1] = (unsigned char)((v >> 8) & 0xFF);
}

static void wav_write_header(FILE *fp, uint32_t data_bytes) {
    unsigned char hdr[44];
    memset(hdr, 0, sizeof(hdr));
    memcpy(hdr, "RIFF", 4);
    wav_put_u32(hdr + 4, 36 + data_bytes);
    memcpy(hdr + 8, "WAVEfmt ", 8);
    wav_put_u32(hdr + 16, 16);
    wav_put_u16(hdr + 20, 1); /* PCM */
    wav_put_u16(hdr + 22, 1); /* mono */
    wav_put_u32(hdr + 24, SAMPLE_RATE);
    wav_put_u32(hdr + 28, SAMPLE_RATE * 2);
    wav_put_u16(hdr + 32, 2);
    wav_put_u16(hdr + 34, 16);
    memcpy(hdr + 36, "data", 4);
    wav_put_u32(hdr + 40, data_bytes);
    fwrite(hdr, 1, sizeof(hdr), fp);
}

static void wav_drain_locked(WavRec *w) {
    int16_t chunk[2048];
    for (;;) {
        uint32_t r = __atomic_load_n(&w->rpos, __ATOMIC_RELAXED);
        uint32_t wp = __atomic_load_n(&w->wpos, __ATOMIC_ACQUIRE);
        uint32_t avail = wp - r;
        if (avail == 0 || !w->fp) break;
        if (avail > 2048) avail = 2048;
        for (uint32_t i = 0; i < avail; i++) chunk[i] = w->ring[(r + i) & WAV_RING_MASK];
        __atomic_store_n(&w->rpos, r + avail, __ATOMIC_RELEASE);
        if ((uint64_t)w->data_bytes + (uint64_t)avail * sizeof(int16_t) > (uint64_t)(UINT32_MAX - 36)) continue;
        size_t wr = fwrite(chunk, sizeof(int16_t), avail, w->fp);
        w->data_bytes += (uint32_t)(wr * sizeof(int16_t));
        if (wr < avail || ferror(w->fp)) {
            fprintf(stderr, "WARN recording write failed (disk full?)\n");
            fflush(stderr);
            FILE *ffp = w->fp;
            uint32_t fbytes = w->data_bytes;
            w->fp = NULL;
            w->data_bytes = 0;
            __atomic_fetch_and(&g_wav_active_mask, ~w->bit, __ATOMIC_RELEASE);
            fseek(ffp, 0, SEEK_SET);
            wav_write_header(ffp, fbytes);
            fclose(ffp);
            break;
        }
    }
}

static void *wav_writer_thread(void *arg) {
    WavRec *w = (WavRec *)arg;
    pthread_mutex_lock(&w->lock);
    while (!w->stop_th) {
        if (!w->fp) {
            /* Idle: sleep indefinitely until a recording starts or shutdown is requested (0% idle CPU) */
            pthread_cond_wait(&w->cv, &w->lock);
            continue;
        }
        wav_drain_locked(w);
        if (w->stop_th || !w->fp) continue;
        struct timespec ts;
#if !defined(_WIN32) && !defined(__APPLE__)
        clock_gettime(CLOCK_MONOTONIC, &ts);
#else
        clock_gettime(CLOCK_REALTIME, &ts);
#endif
        ts.tv_nsec += 20000000L; /* 20 ms flush cadence while recording */
        if (ts.tv_nsec >= 1000000000L) { ts.tv_sec++; ts.tv_nsec -= 1000000000L; }
        pthread_cond_timedwait(&w->cv, &w->lock, &ts);
    }
    wav_drain_locked(w);
    pthread_mutex_unlock(&w->lock);
    return NULL;
}

static void wav_ensure_thread_locked(WavRec *w) {
    if (!w->cv_inited) {
#if !defined(_WIN32) && !defined(__APPLE__)
        pthread_condattr_t ca;
        if (pthread_condattr_init(&ca) == 0) {
            pthread_condattr_setclock(&ca, CLOCK_MONOTONIC);
            pthread_cond_init(&w->cv, &ca);
            pthread_condattr_destroy(&ca);
        }
#endif
        w->cv_inited = 1;
    }
    if (!w->th_started) {
        w->stop_th = 0;
        if (pthread_create(&w->th, NULL, wav_writer_thread, w) == 0) w->th_started = 1;
    }
}

static void wav_wait_push_idle(void) {
    while (__atomic_load_n(&g_wav_pushing, __ATOMIC_SEQ_CST) != 0) {
#ifdef _WIN32
        Sleep(0);
#else
        usleep(50);
#endif
    }
}

#ifndef N3K0_ENGINE_NO_MAIN
static void wav_stop_rec(WavRec *w) {
    FILE *fp = NULL;
    uint32_t bytes = 0;
    pthread_mutex_lock(&w->lock);
    __atomic_fetch_and(&g_wav_active_mask, ~w->bit, __ATOMIC_SEQ_CST);
    wav_wait_push_idle();
    wav_drain_locked(w);
    fp = w->fp;
    bytes = w->data_bytes;
    w->fp = NULL;
    w->data_bytes = 0;
    __atomic_store_n(&w->rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&w->wpos, 0u, __ATOMIC_RELEASE);
    pthread_cond_signal(&w->cv);
    pthread_mutex_unlock(&w->lock);
    if (fp) {
        fseek(fp, 0, SEEK_SET);
        wav_write_header(fp, bytes);
        fclose(fp);
    }
}
#endif

static void wav_stop_all(void) {
    pthread_mutex_lock(&g_wav_wet.lock);
    pthread_mutex_lock(&g_wav_dry.lock);
    __atomic_store_n(&g_wav_active_mask, 0, __ATOMIC_SEQ_CST);
    wav_wait_push_idle();
    wav_drain_locked(&g_wav_wet);
    wav_drain_locked(&g_wav_dry);
    FILE *fp_w = g_wav_wet.fp;
    uint32_t bytes_w = g_wav_wet.data_bytes;
    g_wav_wet.fp = NULL;
    g_wav_wet.data_bytes = 0;
    __atomic_store_n(&g_wav_wet.rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&g_wav_wet.wpos, 0u, __ATOMIC_RELEASE);
    FILE *fp_d = g_wav_dry.fp;
    uint32_t bytes_d = g_wav_dry.data_bytes;
    g_wav_dry.fp = NULL;
    g_wav_dry.data_bytes = 0;
    __atomic_store_n(&g_wav_dry.rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&g_wav_dry.wpos, 0u, __ATOMIC_RELEASE);
    pthread_cond_signal(&g_wav_dry.cv);
    pthread_cond_signal(&g_wav_wet.cv);
    pthread_mutex_unlock(&g_wav_dry.lock);
    pthread_mutex_unlock(&g_wav_wet.lock);
    if (fp_w) {
        fseek(fp_w, 0, SEEK_SET);
        wav_write_header(fp_w, bytes_w);
        fclose(fp_w);
    }
    if (fp_d) {
        fseek(fp_d, 0, SEEK_SET);
        wav_write_header(fp_d, bytes_d);
        fclose(fp_d);
    }
}

static void wav_shutdown_threads(void) {
    wav_stop_all();
    WavRec *recs[2] = {&g_wav_wet, &g_wav_dry};
    for (int i = 0; i < 2; i++) {
        pthread_mutex_lock(&recs[i]->lock);
        int started = recs[i]->th_started;
        pthread_t th = recs[i]->th;
        recs[i]->stop_th = 1;
        recs[i]->th_started = 0;
        pthread_cond_signal(&recs[i]->cv);
        pthread_mutex_unlock(&recs[i]->lock);
        if (started) pthread_join(th, NULL);
    }
}

static void wav_start_pair(const char *wet_path, const char *dry_path) {
    wav_stop_all();
    FILE *fp_w = (wet_path && wet_path[0]) ? fopen_utf8(wet_path, "wb") : NULL;
    FILE *fp_d = (dry_path && dry_path[0]) ? fopen_utf8(dry_path, "wb") : NULL;
    if (wet_path && wet_path[0] && !fp_w) {
        fprintf(stderr, "WARN cannot open recording file: %s\n", wet_path);
        fflush(stderr);
    }
    if (dry_path && dry_path[0] && !fp_d) {
        fprintf(stderr, "WARN cannot open dry recording file: %s\n", dry_path);
        fflush(stderr);
    }
    if (fp_w) wav_write_header(fp_w, 0);
    if (fp_d) wav_write_header(fp_d, 0);
    int mask = 0;
    pthread_mutex_lock(&g_wav_wet.lock);
    pthread_mutex_lock(&g_wav_dry.lock);
    /* Quiesce any concurrent pusher and capture any previously open FILE* under lock */
    __atomic_store_n(&g_wav_active_mask, 0, __ATOMIC_SEQ_CST);
    wav_wait_push_idle();
    FILE *old_w = g_wav_wet.fp;
    uint32_t old_wb = g_wav_wet.data_bytes;
    FILE *old_d = g_wav_dry.fp;
    uint32_t old_db = g_wav_dry.data_bytes;
    g_wav_wet.fp = NULL;
    g_wav_wet.data_bytes = 0;
    g_wav_dry.fp = NULL;
    g_wav_dry.data_bytes = 0;
    if (fp_w) {
        g_wav_wet.fp = fp_w;
        g_wav_wet.data_bytes = 0;
        __atomic_store_n(&g_wav_wet.rpos, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&g_wav_wet.wpos, 0u, __ATOMIC_RELEASE);
        wav_ensure_thread_locked(&g_wav_wet);
        mask |= g_wav_wet.bit;
    }
    if (fp_d) {
        g_wav_dry.fp = fp_d;
        g_wav_dry.data_bytes = 0;
        __atomic_store_n(&g_wav_dry.rpos, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&g_wav_dry.wpos, 0u, __ATOMIC_RELEASE);
        wav_ensure_thread_locked(&g_wav_dry);
        mask |= g_wav_dry.bit;
    }
    /* Publish both streams in one atomic store so wet and dry WAVs start on the exact same sample */
    __atomic_store_n(&g_wav_active_mask, mask, __ATOMIC_RELEASE);
    if (fp_w) pthread_cond_signal(&g_wav_wet.cv);
    if (fp_d) pthread_cond_signal(&g_wav_dry.cv);
    pthread_mutex_unlock(&g_wav_dry.lock);
    pthread_mutex_unlock(&g_wav_wet.lock);
    if (old_w) {
        fseek(old_w, 0, SEEK_SET);
        wav_write_header(old_w, old_wb);
        fclose(old_w);
    }
    if (old_d) {
        fseek(old_d, 0, SEEK_SET);
        wav_write_header(old_d, old_db);
        fclose(old_d);
    }
}

#ifndef N3K0_ENGINE_NO_MAIN
static void wav_start_rec(WavRec *w, const char *path) {
    wav_stop_rec(w);
    FILE *fp = fopen_utf8(path, "wb");
    if (!fp) {
        fprintf(stderr, "WARN cannot open recording file: %s\n", path);
        fflush(stderr);
        return;
    }
    wav_write_header(fp, 0);
    pthread_mutex_lock(&w->lock);
    FILE *old = w->fp;
    uint32_t old_bytes = w->data_bytes;
    w->fp = fp;
    w->data_bytes = 0;
    __atomic_store_n(&w->rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&w->wpos, 0u, __ATOMIC_RELEASE);
    wav_ensure_thread_locked(w);
    __atomic_fetch_or(&g_wav_active_mask, w->bit, __ATOMIC_RELEASE);
    pthread_cond_signal(&w->cv);
    pthread_mutex_unlock(&w->lock);
    if (old) {
        fseek(old, 0, SEEK_SET);
        wav_write_header(old, old_bytes);
        fclose(old);
    }
}
#endif

static void wav_push_ring(WavRec *w, const float *mono, int n) {
    if (n > BLOCK_SIZE) n = BLOCK_SIZE;
    uint32_t r = __atomic_load_n(&w->rpos, __ATOMIC_ACQUIRE);
    uint32_t wp = __atomic_load_n(&w->wpos, __ATOMIC_RELAXED);
    uint32_t space = WAV_RING_CAP - (wp - r);
    if (space >= (uint32_t)n) {
        for (int i = 0; i < n; i++) {
            float v = mono[i];
            if (!isfinite(v)) v = 0.0f;
            else if (v > 1.0f) v = 1.0f;
            else if (v < -1.0f) v = -1.0f;
            w->ring[(wp + (uint32_t)i) & WAV_RING_MASK] = (int16_t)(v * 32767.0f);
        }
        __atomic_store_n(&w->wpos, wp + (uint32_t)n, __ATOMIC_RELEASE);
    }
}

/* Lock-free realtime audio-thread push into async WAV rings (single atomic mask guarantees 0-sample wet/dry offset) */
static void wav_write_pair(const float *wet, const float *dry, int n) {
    if (!__atomic_load_n(&g_wav_active_mask, __ATOMIC_RELAXED) || n <= 0) return;
    __atomic_fetch_add(&g_wav_pushing, 1, __ATOMIC_SEQ_CST);
    int mask = __atomic_load_n(&g_wav_active_mask, __ATOMIC_SEQ_CST);
    if (mask & 1) wav_push_ring(&g_wav_wet, wet, n);
    if (mask & 2) wav_push_ring(&g_wav_dry, dry, n);
    __atomic_fetch_sub(&g_wav_pushing, 1, __ATOMIC_RELEASE);
}

/* ------------------------------------------------------------------ */
/* Platform audio I/O rings, MMCSS (Windows) & wakeup                  */
/* ------------------------------------------------------------------ */
#ifdef _WIN32
static RtRing g_in_ring;
static RtRing g_out_ring;
static RtRing g_mon_ring;
static HANDLE g_in_wake_ev = NULL;
static int g_win_mon_enabled = 0;        /* atomic */
static uint32_t g_win_mon_gain_bits = 0; /* atomic IEEE-754 float bits */
#ifdef N3K0_HAVE_AEC
static RtRing g_aec_ref;
#endif

static inline float win_load_f32(const uint32_t *slot) {
    uint32_t b = __atomic_load_n(slot, __ATOMIC_ACQUIRE);
    float v;
    memcpy(&v, &b, sizeof(v));
    return v;
}

static inline void win_store_f32(uint32_t *slot, float v) {
    uint32_t b;
    memcpy(&b, &v, sizeof(v));
    __atomic_store_n(slot, b, __ATOMIC_RELEASE);
}

static void win_cap_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)out;
    if (!in || frames == 0) return;
    rt_ring_push(&g_in_ring, (const float *)in, (unsigned)frames, 6144u);
    HANDLE ev = __atomic_load_n(&g_in_wake_ev, __ATOMIC_ACQUIRE);
    if (ev && rt_ring_count(&g_in_ring) >= BLOCK_SIZE) SetEvent(ev);
}

#ifdef N3K0_HAVE_AEC
static void win_loop_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)out;
    if (!in || frames == 0) return;
    rt_ring_push(&g_aec_ref, (const float *)in, (unsigned)frames, 6144u);
}
#endif

static void win_out_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)in;
    if (!out || frames == 0) return;
    rt_ring_pop_play_stereo(&g_out_ring, (float *)out, (unsigned)frames, 1.0f,
                            (double)(BLOCK_SIZE * 3), 512u, 1024u);
}

static void win_mon_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)in;
    if (!out || frames == 0) return;
    float *o = (float *)out;
    if (!__atomic_load_n(&g_win_mon_enabled, __ATOMIC_ACQUIRE)) {
        rt_ring_consumer_discard(&g_mon_ring, (double)(BLOCK_SIZE * 3));
        memset(o, 0, (size_t)frames * 2 * sizeof(float));
        return;
    }
    float gain = win_load_f32(&g_win_mon_gain_bits);
    rt_ring_pop_play_stereo(&g_mon_ring, o, (unsigned)frames, gain,
                            (double)(BLOCK_SIZE * 3), 512u, 1024u);
}

/* Boost Windows DSP processing thread to MMCSS "Pro Audio" so games never starve it */
typedef HANDLE(WINAPI *fn_av_set_mm)(LPCWSTR, LPDWORD);
typedef BOOL(WINAPI *fn_av_revert_mm)(HANDLE);
typedef struct {
    HMODULE mod;
    HANDLE task;
    fn_av_revert_mm revert;
} WinMmcss;

static void win_mmcss_begin(WinMmcss *m) {
    memset(m, 0, sizeof(*m));
    m->mod = LoadLibraryW(L"avrt.dll");
    if (!m->mod) return;
    fn_av_set_mm set_fn = (fn_av_set_mm)(void *)GetProcAddress(m->mod, "AvSetMmThreadCharacteristicsW");
    m->revert = (fn_av_revert_mm)(void *)GetProcAddress(m->mod, "AvRevertMmThreadCharacteristics");
    if (set_fn) {
        DWORD idx = 0;
        m->task = set_fn(L"Pro Audio", &idx);
    }
}

static void win_mmcss_end(WinMmcss *m) {
    if (m->task && m->revert) m->revert(m->task);
    if (m->mod) FreeLibrary(m->mod);
    memset(m, 0, sizeof(*m));
}

#ifndef N3K0_ENGINE_NO_MAIN
static void print_json_str(FILE *fp, const char *s) {
    fputc('"', fp);
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        if (*p == '"' || *p == '\\') {
            fputc('\\', fp);
            fputc((int)*p, fp);
        } else if (*p < 0x20) {
            fprintf(fp, "\\u%04x", (unsigned)*p);
        } else {
            fputc((int)*p, fp);
        }
    }
    fputc('"', fp);
}

static int win_list_devices(void) {
    ma_context ctx;
    ma_backend backends[] = {ma_backend_wasapi};
    if (ma_context_init(backends, 1, NULL, &ctx) != MA_SUCCESS) {
        fprintf(stderr, "ERROR cannot initialize WASAPI context\n");
        return 1;
    }
    ma_device_info *play = NULL, *cap = NULL;
    ma_uint32 nplay = 0, ncap = 0;
    if (ma_context_get_devices(&ctx, &play, &nplay, &cap, &ncap) != MA_SUCCESS) {
        fprintf(stderr, "ERROR cannot enumerate WASAPI devices\n");
        ma_context_uninit(&ctx);
        return 1;
    }
    fputs("{\"sources\":[", stdout);
    for (ma_uint32 i = 0; i < ncap; i++) {
        if (i > 0) fputc(',', stdout);
        fputc('[', stdout);
        print_json_str(stdout, cap[i].name);
        fputc(',', stdout);
        print_json_str(stdout, cap[i].name);
        fputc(']', stdout);
    }
    fputs("],\"sinks\":[", stdout);
    for (ma_uint32 i = 0; i < nplay; i++) {
        if (i > 0) fputc(',', stdout);
        fputc('[', stdout);
        print_json_str(stdout, play[i].name);
        fputc(',', stdout);
        print_json_str(stdout, play[i].name);
        fputc(']', stdout);
    }
    fputs("]}\n", stdout);
    fflush(stdout);
    ma_context_uninit(&ctx);
    return 0;
}
#endif /* !N3K0_ENGINE_NO_MAIN */

static int ci_contains(const char *hay, const char *needle) {
    if (!needle || !*needle) return 0;
    size_t nlen = strlen(needle);
    for (const char *p = hay; *p; p++) {
        size_t i = 0;
        while (i < nlen && p[i] && tolower((unsigned char)p[i]) == tolower((unsigned char)needle[i])) i++;
        if (i == nlen) return 1;
    }
    return 0;
}

static const ma_device_id *win_find_device(const ma_device_info *list, ma_uint32 count, const char *wanted) {
    if (!wanted || !*wanted) return NULL;
    for (ma_uint32 i = 0; i < count; i++)
        if (!strcmp(list[i].name, wanted)) return &list[i].id;
    for (ma_uint32 i = 0; i < count; i++)
        if (ci_contains(list[i].name, wanted)) return &list[i].id;
    return NULL;
}

#ifndef N3K0_ENGINE_NO_MAIN
static void win_utf8_argv(int *argc_out, char ***argv_out) {
    int wargc = 0;
    LPWSTR *wargv = CommandLineToArgvW(GetCommandLineW(), &wargc);
    if (!wargv || wargc <= 0) return;
    char **uargv = (char **)calloc((size_t)wargc + 1, sizeof(char *));
    if (!uargv) {
        LocalFree(wargv);
        return;
    }
    for (int i = 0; i < wargc; i++) {
        int need = WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, NULL, 0, NULL, NULL);
        if (need > 0) {
            uargv[i] = (char *)malloc((size_t)need);
            if (uargv[i]) WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, uargv[i], need, NULL, NULL);
        }
        if (!uargv[i]) uargv[i] = _strdup("");
    }
    LocalFree(wargv);
    *argc_out = wargc;
    *argv_out = uargv;
}
#endif /* !N3K0_ENGINE_NO_MAIN */
#endif /* _WIN32 */

#ifndef _WIN32
static LinuxAudio *g_la_active = NULL;
#endif
static pthread_mutex_t g_wake_lock = PTHREAD_MUTEX_INITIALIZER;

static void wake_all(void) {
    pthread_mutex_lock(&g_wake_lock);
#ifdef _WIN32
    HANDLE ev = __atomic_load_n(&g_in_wake_ev, __ATOMIC_ACQUIRE);
    if (ev) SetEvent(ev);
#else
    LinuxAudio *la = __atomic_load_n(&g_la_active, __ATOMIC_ACQUIRE);
    if (la) linux_audio_wake(la);
#endif
    pthread_mutex_unlock(&g_wake_lock);
}

#ifndef N3K0_ENGINE_NO_MAIN
static void handle_sig(int sig) {
    (void)sig;
    __atomic_store_n(&g_running, 0, __ATOMIC_RELAXED);
#ifndef _WIN32
    LinuxAudio *la = __atomic_load_n(&g_la_active, __ATOMIC_RELAXED);
    if (la && la->wake_fd >= 0) {
        uint64_t one = 1;
        ssize_t r = write(la->wake_fd, &one, sizeof(one));
        (void)r;
    }
#endif
}

/* ------------------------------------------------------------------ */
/* Control thread (stdin). Uses raw read() on POSIX so buffered lines  */
/* are never stranded behind poll().                                   */
/* ------------------------------------------------------------------ */
static void handle_line(char *line) {
    size_t l = strlen(line);
    while (l > 0 && (line[l - 1] == '\n' || line[l - 1] == '\r')) line[--l] = '\0';
    char cmd[32], key[64];
    double v;
    if (!strcmp(line, "quit")) {
        __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
        wake_all();
        return;
    }
    if (!strcmp(line, "rvc_unload")) {
        pthread_mutex_lock(&g_lock);
        g_rvc_cmd = 2;
        pthread_mutex_unlock(&g_lock);
        return;
    }
    if (!strncmp(line, "rvc_load ", 9) && line[9] != '\0') {
        /* format: rvc_load <voice_onnx>|<contentvec_onnx>|<fcpe_onnx>|<index>[|<voice2_onnx>] */
        char *parts[5] = {NULL, NULL, NULL, NULL, NULL};
        char *cur = line + 9;
        for (int i = 0; i < 5; i++) {
            parts[i] = cur;
            char *bar = strchr(cur, '|');
            if (!bar) break;
            *bar = '\0';
            cur = bar + 1;
        }
        pthread_mutex_lock(&g_lock);
        snprintf(g_rvc_voice, sizeof(g_rvc_voice), "%s", parts[0] ? parts[0] : "");
        snprintf(g_rvc_vec, sizeof(g_rvc_vec), "%s", parts[1] ? parts[1] : "");
        snprintf(g_rvc_fcpe, sizeof(g_rvc_fcpe), "%s", parts[2] ? parts[2] : "");
        snprintf(g_rvc_index, sizeof(g_rvc_index), "%s", parts[3] ? parts[3] : "");
        snprintf(g_rvc_voice2, sizeof(g_rvc_voice2), "%s", parts[4] ? parts[4] : "");
        g_rvc_cmd = 1;
        pthread_mutex_unlock(&g_lock);
        return;
    }
    if (!strcmp(line, "record_stop")) {
        wav_stop_all();
        return;
    }
    if (!strncmp(line, "record_pair ", 12) && line[12] != '\0') {
        char *bar = strchr(line + 12, '|');
        if (bar) {
            *bar = '\0';
            wav_start_pair(line + 12, bar + 1);
        } else {
            wav_start_pair(line + 12, "");
        }
        return;
    }
    if (!strncmp(line, "record_dry ", 11) && line[11] != '\0') {
        wav_start_rec(&g_wav_dry, line + 11);
        return;
    }
    if (!strncmp(line, "record ", 7) && line[7] != '\0') {
        wav_start_rec(&g_wav_wet, line + 7);
        return;
    }
    if (!strncmp(line, "batch ", 6) && line[6] != '\0') {
        /* Truly atomic multi-parameter commit under a single g_lock acquisition */
        pthread_mutex_lock(&g_lock);
        char *cur = line + 6;
        while (*cur) {
            char *semi = strchr(cur, ';');
            if (semi) *semi = '\0';
            if (*cur) apply_kv_locked(cur);
            if (!semi) break;
            cur = semi + 1;
        }
        pthread_mutex_unlock(&g_lock);
        return;
    }
    if (sscanf(line, "%31s %63s %lf", cmd, key, &v) == 3 && !strcmp(cmd, "set")) apply_param(key, v);
}

static void *stdin_thread(void *arg) {
    (void)arg;
#ifdef _WIN32
    HANDLE hIn = GetStdHandle(STD_INPUT_HANDLE);
    char buf[4096];
    size_t len = 0;
    DWORD ftype = (hIn != INVALID_HANDLE_VALUE && hIn != NULL) ? GetFileType(hIn) : FILE_TYPE_UNKNOWN;
    DWORD mode = 0;
    int is_console = (ftype == FILE_TYPE_CHAR && GetConsoleMode(hIn, &mode));
    int is_pipe = (ftype == FILE_TYPE_PIPE);
    int discard = 0;
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE) && hIn != INVALID_HANDLE_VALUE && hIn != NULL) {
        if (is_console) {
            DWORD wr = WaitForSingleObject(hIn, 50);
            if (wr == WAIT_TIMEOUT) continue;
            if (wr != WAIT_OBJECT_0) break;
            INPUT_RECORD ir;
            DWORD nev = 0;
            if (!ReadConsoleInputW(hIn, &ir, 1, &nev) || nev == 0) continue;
            if (ir.EventType != KEY_EVENT || !ir.Event.KeyEvent.bKeyDown) continue;
            wchar_t wc = ir.Event.KeyEvent.uChar.UnicodeChar;
            if (wc == L'\r' || wc == L'\n') {
                buf[len] = '\0';
                if (!discard) handle_line(buf);
                len = 0;
                discard = 0;
            } else if (wc == L'\b' && len > 0) {
                /* pop one UTF-8 character cleanly */
                do {
                    len--;
                } while (len > 0 && (buf[len] & 0xC0) == 0x80);
            } else if (wc >= 0x20) {
                char u8[4];
                int nu = WideCharToMultiByte(CP_UTF8, 0, &wc, 1, u8, sizeof(u8), NULL, NULL);
                if (nu > 0) {
                    if (len + (size_t)nu < sizeof(buf)) {
                        memcpy(buf + len, u8, (size_t)nu);
                        len += (size_t)nu;
                    } else {
                        discard = 1;
                    }
                }
            }
            continue;
        } else if (is_pipe) {
            DWORD avail = 0;
            if (!PeekNamedPipe(hIn, NULL, 0, NULL, &avail, NULL)) {
                /* parent closed the pipe / died -> stop */
                __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
                wake_all();
                break;
            }
            if (avail == 0) {
                Sleep(25);
                continue;
            }
        } else if (ftype != FILE_TYPE_DISK) {
            /* NUL or unknown non-interactive stdin: keep running until signal */
            Sleep(50);
            continue;
        }
        DWORD nread = 0;
        if (!ReadFile(hIn, buf + len, (DWORD)(sizeof(buf) - 1 - len), &nread, NULL) || nread == 0) {
            if (ftype == FILE_TYPE_DISK) break; /* EOF on redirected file; keep running until signal */
            __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
            wake_all();
            break;
        }
        len += (size_t)nread;
        buf[len] = '\0';
        char *start = buf, *nl;
        while ((nl = strchr(start, '\n')) != NULL) {
            *nl = '\0';
            if (!discard) handle_line(start);
            discard = 0;
            start = nl + 1;
        }
        len = strlen(start);
        memmove(buf, start, len);
        if (len >= sizeof(buf) - 1) {
            len = 0;
            discard = 1;
        }
    }
    return NULL;
#else
    char buf[4096];
    size_t len = 0;
    int discard = 0;
    struct pollfd pfd = {.fd = STDIN_FILENO, .events = POLLIN};
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
        int rc = poll(&pfd, 1, 100);
        if (rc < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (rc == 0) continue;
        ssize_t n = read(STDIN_FILENO, buf + len, sizeof(buf) - 1 - len);
        if (n <= 0) { /* parent closed the pipe / died -> stop */
            __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
            wake_all();
            break;
        }
        len += (size_t)n;
        buf[len] = '\0';
        char *start = buf, *nl;
        while ((nl = strchr(start, '\n')) != NULL) {
            *nl = '\0';
            if (!discard) handle_line(start);
            discard = 0;
            start = nl + 1;
        }
        len = strlen(start);
        memmove(buf, start, len);
        if (len >= sizeof(buf) - 1) { /* overlong garbage line: discard until next newline */
            len = 0;
            discard = 1;
        }
    }
    return NULL;
#endif
}
#endif /* !N3K0_ENGINE_NO_MAIN */
#endif /* !N3K0_ENGINE_AS_LIB */

#include "src/denoise.h"
#include "src/trackers.h"
#include "src/source_filter.h"
#include "src/cepstral.h"
#include "src/psola.h"

/* ------------------------------------------------------------------ */
/* Engine                                                              */
/* ------------------------------------------------------------------ */
enum { BK_CEP = 0, BK_PSOLA = 1 };

typedef struct {
    Fifo dry;
    FlagFifo flags;
    unsigned latency; /* samples from input to output (DSP part) */

    SvfFilter hpf1, hpf2;
    SvfFilter contour, body, pres, air;
    SvfFilter comp_sc_hpf;
    DeEsser deess;
    KWeight kw;
    PeakLimiter lim;
    N3k0Spec spec;
    int hpf_mode;
    double comp_gr_db;
    PitchTracker pt;
    TimbreTracker tt;
    int tt_tick;
    int64_t pt_last_com;
    double prev_ps_f0;
    int pt_voiced_streak;
    int relearn_epoch;
    double extra_lat_ms;
    double io_lat_samples; /* live measured I/O ring fill (0 = static estimate) */
    uint32_t io_xruns;     /* cumulative overrun recoveries + underruns */
    double spk_cusum;
    int spk_sw_count;
    int spk_xfade;
    double spk_xf_from_gm, spk_xf_to_gm;
    double spk_xf_from_h12, spk_xf_to_h12;
    double formant_cur, contour_formant;

    /* adaptive noise floor (auto gate) */
    float nf_hist[750];
    int nf_pos, nf_n, nf_tick, nf_sub;
    double nf_pair_sq;
    double noise_db, gate_thr_db;

    /* output leveller */
    double lvl_db, lvl_gain_db, lvl_sm;
    double lvl_acc;
    int lvl_n;

    /* input-side gate detector */
    double det_env;
    int det_open;
    /* output-side look-ahead expander */
    int win_sum, hold;
    double gate_gain;

    double comp_env;
    double sm_in, sm_makeup, sm_wet, byp, lo_blend;
    double cur_st, applied_st, applied_formant;
    int was_ready, fast_slew, last_voice_mode;
    double contour_st; /* per-block intonation expansion term */

    SFStage sf;
    CepStage cep;
    double dl_dry[CEP_MAX_LAT], dl_gate[CEP_MAX_LAT];
    int dl_pos, dl_len;

    double m_in_sq, m_in_peak, m_out_sq, m_peak;
    int m_blocks;

    /* speech backend (PSOLA) + backend switching */
    Denoiser dn;
    GtcrnDenoiser gtcrn;
    int gtcrn_tried;
    unsigned last_dn_delay;
    double last_gtcrn_strength;
    double last_bark_strength;
    float dn_dry_ring[2048];
    uint64_t dn_dry_pos;
    Psola ps;
    NeuralPolish np;
    RvcEngine rvc;
    float rvc_dry_ring[RVC_OUT_CAP];
    unsigned rvc_dry_pos;
    int rvc_active_last;
    int rvc_dsp_skipped;
    int rvc_dsp_preroll;
    int mode_slew;
    int low_latency;
    float np_dry_delay[NP_LAT_PIPE];
    int np_dry_pos;
    int backend;
    int cep_auto_active;
    int cep_auto_cnt;
    unsigned lat_active;
    int sw_phase, sw_hold;
    double sw_gain, sm_mute;
    float dry_aligned[BLOCK_SIZE]; /* latency-aligned dry block for simultaneous Dry/Wet test recording */
    /* Reentrant per-instance work buffers (zero static scratch arrays) */
    float w_mono[BLOCK_SIZE];
    float w_raw[BLOCK_SIZE];
    float w_psout[BLOCK_SIZE];
    float w_rvcout[BLOCK_SIZE];
    float w_rvcmix[BLOCK_SIZE];
    float w_ydsp[BLOCK_SIZE];
    float w_yrvc[BLOCK_SIZE];
    float w_dsp_dry[BLOCK_SIZE];
    float w_rvc_dry[BLOCK_SIZE];
    float w_sorted[750];
    double w_vbs[BLOCK_SIZE];
    double w_vsf[BLOCK_SIZE];
    double w_dryb[BLOCK_SIZE];
    double w_gateb[BLOCK_SIZE];
    double w_vbuf[BLOCK_SIZE];
#ifdef N3K0_ENGINE_AS_LIB
    Params inst_p;                 /* guarded by inst_lock (external writers) */
    uint32_t inst_pub_words[(sizeof(Params) + 3u) / 4u]; /* atomic seqlock payload */
    int inst_pub_relearn;          /* atomic relearn epoch published under inst_pub_seq */
    uint32_t inst_pub_seq;         /* even = stable, odd = update in progress */
    Params inst_audio;             /* audio-thread-owned working Params */
    int inst_audio_dirty;          /* audio-thread-owned dirty flag */
    int inst_audio_relearn;        /* last consumed relearn epoch */
    int inst_audio_relearn_pending;/* audio-thread-owned relearn request */
    uint32_t inst_audio_seq;       /* last consumed inst_pub_seq */
    pthread_mutex_t inst_lock;
#endif
#ifdef N3K0_ENGINE_NO_MAIN
    int use_iso_p;
    Params iso_p;
    int iso_dirty;
#endif
} Engine;

static double target_shift_st(const Engine *e, const Params *p) {
    switch (p->pitch_mode) {
    case PITCH_FIXED:
        return p->pitch_st;
    case PITCH_AUTO:
        if (!e->pt.ready) return e->cur_st; /* hold until the speaker's pitch is known */
        if (p->voice_mode == MODE_MASC)
            return clampd(12.0 * (log2(p->target_hz) - e->pt.est_log2), -p->max_st, 0.0);
        return clampd(12.0 * (log2(p->target_hz) - e->pt.est_log2), 0.0, p->max_st);
    default:
        return 0.0;
    }
}

static double formant_target(const Engine *e, const Params *p) {
    if (!p->auto_formant || !e->tt.ready) return p->formant;
    /* smooth confidence weight combining frame count and vowel-cluster coverage */
    double w = e->tt.conf;
    if (p->voice_mode == MODE_MASC) {
        double mult = pow(2.0, w * (log2(REF_FEMALE_GM) - e->tt.est_log2));
        /* Pitch-aware cap: prevent warm female voices from backing off too far, while protecting male voices */
        double max_mult = 1.25;
        if (e->pt.ready) {
            double f0_e = pow(2.0, e->pt.est_log2);
            double fem_p = clampd((f0_e - 155.0) / 45.0, 0.0, 1.0);
            max_mult = 1.25 - 0.17 * fem_p;
        }
        mult = clampd(mult, 0.85, max_mult);
        double f = p->formant * mult;
        /* never shift an already-male voice upward, and avoid hollow/giant over-shifting below ~0.79x */
        if (p->formant <= 1.0) f = clampd(f, fmin(0.79, p->formant), 1.0);
        return clampd(f, 0.7, 1.5);
    }
    double mult = pow(2.0, w * (log2(REF_MALE_GM) - e->tt.est_log2));
    /* Pitch-aware floor: prevent bright male voices (<180 Hz) from being under-shifted, while still
     * backing off cleanly for already-high / female voices (>=182 Hz). */
    double min_mult = 0.80;
    if (e->pt.ready) {
        double f0_e = pow(2.0, e->pt.est_log2);
        double male_p = clampd((182.0 - f0_e) / 32.0, 0.0, 1.0);
        min_mult = 0.80 + 0.16 * male_p;
    }
    mult = clampd(mult, min_mult, 1.15);
    double f = p->formant * mult;
    /* never make a voice more masculine, and never push the resonances far beyond natural female/male
     * ratios (~1.15-1.20): over-shifted formants read as a child / "small person" */
    if (p->formant >= 1.0) f = clampd(f, 1.0, fmax(1.25, p->formant));
    return clampd(f, 0.7, 1.5);
}

static void engine_update_filters(Engine *e, const Params *p) {
    /* Adaptive HPF: 60 Hz in Masculine mode (preserves 70-85 Hz bass fundamentals), 80 Hz in Feminine */
    if (e->hpf_mode != p->voice_mode) {
        double hpf_fc = (p->voice_mode == MODE_MASC) ? 60.0 : 80.0;
        svf_set_highpass(&e->hpf1, hpf_fc, 0.5412, SAMPLE_RATE);
        svf_set_highpass(&e->hpf2, hpf_fc, 1.3066, SAMPLE_RATE);
        e->hpf_mode = p->voice_mode;
    }
    /* Click-free TPT-SVF EQ (contour anti-honk/anti-boom + body, presence, air) */
    double amt = clampd(fabs(e->formant_cur - 1.0) / 0.10, 0.0, 1.5);
    if (p->voice_mode == MODE_MASC)
        svf_set_bell(&e->contour, 340.0, 1.0, -1.5 * amt, SAMPLE_RATE);
    else
        svf_set_bell(&e->contour, 950.0, 0.9, -1.0 * amt, SAMPLE_RATE);
    e->contour_formant = e->formant_cur;
    svf_set_lowshelf(&e->body, 180.0, 0.7, p->body_db, SAMPLE_RATE);
    svf_set_bell(&e->pres, 3000.0, 1.0, p->pres_db, SAMPLE_RATE);
    svf_set_highshelf(&e->air, 9500.0, 0.7, p->air_db, SAMPLE_RATE);
}

/* change a FIFO's delay in place (used while the output is muted for a backend switch) */
static void fifo_set_delay(Fifo *f, unsigned target) {
    f->owed = 0;
    while (f->count > target) {
        f->head = (f->head + 1) & FIFO_MASK;
        f->count--;
    }
    while (f->count < target) {
        f->head = (f->head - 1) & FIFO_MASK;
        f->d[f->head] = 0.0f;
        f->count++;
    }
}

static void flags_set_delay(FlagFifo *f, unsigned target, int *win_sum) {
    while (f->count > target) {
        f->head = (f->head + 1) & FIFO_MASK;
        f->count--;
    }
    while (f->count < target) {
        f->head = (f->head - 1) & FIFO_MASK;
        f->d[f->head] = 0;
        f->count++;
    }
    int s = 0;
    for (unsigned i = 0; i <= GATE_LOOKAHEAD && i < f->count; i++) s += f->d[(f->head + i) & FIFO_MASK];
    *win_sum = s;
}

static int engine_init_ex(Engine *e, const Params *iso_params, int low_latency, double f0_init,
                          double timbre_init, double h12_init, double conf_init,
                          const char *iso_rvc_voice, const char *iso_rvc_voice2, const char *iso_rvc_vec,
                          const char *iso_rvc_fcpe, const char *iso_rvc_index) {
    memset(e, 0, sizeof(*e));

    Params p;
#ifdef N3K0_ENGINE_AS_LIB
    (void)iso_params; (void)iso_rvc_voice; (void)iso_rvc_voice2;
    (void)iso_rvc_vec; (void)iso_rvc_fcpe; (void)iso_rvc_index;
    pthread_mutex_init(&e->inst_lock, NULL);
    e->inst_p = g_p;
    n3k0_seqlock_write_words(e->inst_pub_words, &g_p, sizeof(Params));
    e->inst_audio = g_p;
    e->inst_audio_dirty = 1;
    p = e->inst_audio;
#else
#ifdef N3K0_ENGINE_NO_MAIN
    if (iso_params) {
        e->use_iso_p = 1;
        e->iso_p = *iso_params;
        e->iso_dirty = 1;
        p = *iso_params;
    } else
#else
    (void)iso_params; (void)iso_rvc_voice; (void)iso_rvc_voice2;
    (void)iso_rvc_vec; (void)iso_rvc_fcpe; (void)iso_rvc_index;
#endif
    {
        pthread_mutex_lock(&g_lock);
        p = g_p;
        pthread_mutex_unlock(&g_lock);
    }
#endif

    pt_init(&e->pt, f0_init, conf_init);
    tt_init(&e->tt, timbre_init, conf_init);
    e->formant_cur = formant_target(e, &p);
    e->noise_db = -70.0;
    e->gate_thr_db = p.gate_db;
    e->lvl_gain_db = 0.0;
    e->lvl_sm = 1.0;
    e->was_ready = e->pt.ready;
    e->cur_st = (p.pitch_mode == PITCH_OFF) ? 0.0 : target_shift_st(e, &p);
    if (p.pitch_mode == PITCH_AUTO && !e->pt.ready) e->cur_st = 0.0;

    dn_init(&e->dn);
    sf_init(&e->sf);
    cep_init(&e->cep, low_latency);
    deesser_init(&e->deess, SAMPLE_RATE);
    kw_init(&e->kw, SAMPLE_RATE);
    lim_init(&e->lim);
    n3k0_spec_init(&e->spec);
    svf_set_highpass(&e->comp_sc_hpf, 120.0, 0.7071, SAMPLE_RATE);
    e->hpf_mode = -1;
    if (p.denoise > 0.001 && p.denoise_mode == 1) {
        e->gtcrn_tried = 1;
        gtcrn_init(&e->gtcrn);
    }
    double h12_start = (!isnan(h12_init) && h12_init > -25.0 && h12_init < 35.0)
                           ? h12_init
                           : ((p.voice_mode == MODE_MASC) ? 6.0 : 10.0);
    e->sf.h12_ema = h12_start;
    e->cep.h12_ema = h12_start;
    e->last_voice_mode = p.voice_mode;

    e->low_latency = low_latency ? 1 : 0;
    ps_init(&e->ps, low_latency);
    e->backend = (p.pitch_mode == PITCH_OFF) ? BK_CEP : BK_PSOLA;
    e->lat_active = (e->backend == BK_CEP) ? 0 : (unsigned)e->ps.lat;
    e->dl_len = (e->backend == BK_CEP) ? e->cep.lat : SF_LAT;
    e->dl_pos = 0;
    for (unsigned i = 0; i < e->lat_active; i++) {
        fifo_push(&e->dry, 0.0f);
        e->flags.d[(e->flags.head + e->flags.count) & FIFO_MASK] = 0;
        e->flags.count++;
    }
    e->latency = e->lat_active + (unsigned)e->dl_len;
    e->sw_gain = 1.0;
    e->sm_mute = p.mute ? 0.0 : 1.0;

    engine_update_filters(e, &p);
    e->gate_gain = 0.0;
    e->sm_in = pow(10.0, p.input_gain_db / 20.0);
    e->sm_makeup = pow(10.0, p.makeup_db / 20.0);
    e->sm_wet = p.wet;
    e->byp = p.bypass ? 1.0 : 0.0;
    e->lo_blend = (fabs(e->cur_st) < 0.01 && fabs(e->formant_cur - 1.0) < 0.003) ? 0.0 : 1.0;
    e->applied_st = e->cur_st;
#ifndef N3K0_ENGINE_AS_LIB
#ifdef N3K0_ENGINE_NO_MAIN
    int is_iso_off = e->use_iso_p;
    int is_off = is_iso_off;
#else
    int is_off = g_offline;
#endif
    rvc_init(&e->rvc, !is_off);
    int init_rvc_cmd = 0;
    char iv[1024] = {0}, iv2[1024] = {0}, ic[1024] = {0}, ifc[1024] = {0}, iidx[1024] = {0};
    int iep = p.rvc_ep;
#ifdef N3K0_ENGINE_NO_MAIN
    if (is_iso_off) {
        if (iso_rvc_voice && iso_rvc_voice[0] && iso_rvc_vec && iso_rvc_vec[0]) {
            snprintf(iv, sizeof(iv), "%s", iso_rvc_voice);
            snprintf(iv2, sizeof(iv2), "%s", iso_rvc_voice2 ? iso_rvc_voice2 : "");
            snprintf(ic, sizeof(ic), "%s", iso_rvc_vec);
            snprintf(ifc, sizeof(ifc), "%s", iso_rvc_fcpe ? iso_rvc_fcpe : "");
            snprintf(iidx, sizeof(iidx), "%s", iso_rvc_index ? iso_rvc_index : "");
            init_rvc_cmd = 1;
        }
    } else
#endif
    {
        pthread_mutex_lock(&g_lock);
        init_rvc_cmd = g_rvc_cmd;
        iep = g_p.rvc_ep;
        if (init_rvc_cmd == 1) {
            snprintf(iv, sizeof(iv), "%s", g_rvc_voice);
            snprintf(iv2, sizeof(iv2), "%s", g_rvc_voice2);
            snprintf(ic, sizeof(ic), "%s", g_rvc_vec);
            snprintf(ifc, sizeof(ifc), "%s", g_rvc_fcpe);
            snprintf(iidx, sizeof(iidx), "%s", g_rvc_index);
            g_rvc_cmd = 0;
        }
        pthread_mutex_unlock(&g_lock);
    }
    int offline_rvc_active = 0;
    if (init_rvc_cmd == 1) {
        if (!iv[0] || !ic[0]) {
            fprintf(stderr, "WARN --rvc-voice requires --rvc-vec (skipping RVC Persona load)\n");
            fflush(stderr);
        } else if (is_off) {
            if (rvc_load_sync2(&e->rvc, iv, ic, ifc, iidx, iv2, iep)) {
                e->rvc.active_chunk_ms = rvc_quantize_chunk_ms(p.rvc_chunk_ms);
                e->rvc.latency_samples = rvc_calc_latency_samples(&e->rvc, p.rvc_chunk_ms);
                e->rvc.seen_load_gen = __atomic_load_n(&e->rvc.load_gen, __ATOMIC_ACQUIRE);
                if (p.rvc_enable) {
                    e->rvc.mix = 1.0;
                    e->rvc.primed = 1;
                    offline_rvc_active = 1;
                }
            }
        } else {
            rvc_request_load_async2(&e->rvc, iv, ic, ifc, iidx, iv2, iep);
        }
    }
    np_init_struct(&e->np, SAMPLE_RATE, (!is_off || g_np_force_pipe));
    if (p.neural_polish && !offline_rvc_active && np_load(&e->np)) {
        e->np.mix = 1.0;
        e->np.prime_left = 0;
    }
#else
    (void)rvc_init;
    (void)rvc_free;
    np_init_struct(&e->np, SAMPLE_RATE, 0);
#endif
    return 0;
}

static int engine_init(Engine *e, int low_latency, double f0_init, double timbre_init, double h12_init,
                       double conf_init) {
    return engine_init_ex(e, NULL, low_latency, f0_init, timbre_init, h12_init, conf_init,
                          NULL, NULL, NULL, NULL, NULL);
}

#ifdef N3K0_ENGINE_AS_LIB
/* Allocation-free, thread-free RT-safe in-place DSP reset (for CLAP plug_reset / libn3k0dsp) */
static void engine_reset_dsp(Engine *e, const Params *p) {
    memset(&e->dry, 0, sizeof(e->dry));
    memset(&e->flags, 0, sizeof(e->flags));
    pt_init(&e->pt, 0.0, NAN);
    tt_init(&e->tt, 0.0, NAN);
    e->tt_tick = 0;
    e->pt_last_com = 0;
    e->prev_ps_f0 = 0.0;
    e->pt_voiced_streak = 0;
    e->spk_cusum = 0.0;
    e->spk_xfade = 0;
    e->formant_cur = formant_target(e, p);
    memset(e->nf_hist, 0, sizeof(e->nf_hist));
    e->nf_pos = e->nf_n = e->nf_tick = e->nf_sub = 0;
    e->nf_pair_sq = 0.0;
    e->noise_db = -70.0;
    e->gate_thr_db = p->gate_db;
    e->lvl_db = 0.0;
    e->lvl_gain_db = 0.0;
    e->lvl_sm = 1.0;
    e->lvl_acc = 0.0;
    e->lvl_n = 0;
    e->det_env = 0.0;
    e->det_open = 0;
    e->win_sum = 0;
    e->hold = 0;
    e->gate_gain = 0.0;
    e->comp_env = 0.0;
    e->comp_gr_db = 0.0;
    e->was_ready = 0;
    e->fast_slew = 0;
    e->contour_st = 0.0;
    e->cur_st = (p->pitch_mode == PITCH_OFF) ? 0.0 : target_shift_st(e, p);
    if (p->pitch_mode == PITCH_AUTO && !e->pt.ready) e->cur_st = 0.0;

    dn_init(&e->dn);
    int gtcrn_ok = __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE);
    if (gtcrn_ok) {
        gtcrn_reset(&e->gtcrn);
        e->gtcrn.active = (p->denoise > 0.001 && p->denoise_mode == 1) ? 1 : 0;
    }
    e->dn.active = (p->denoise > 0.001 && !(p->denoise_mode == 1 && gtcrn_ok)) ? 1 : 0;
    e->last_bark_strength = e->dn.active ? p->denoise : 0.0;
    e->rvc_dsp_preroll = 0;
    e->mode_slew = 0;
    np_reset_state(&e->np);
    sf_init(&e->sf);
    cep_init(&e->cep, e->low_latency);
    deesser_init(&e->deess, SAMPLE_RATE);
    kw_init(&e->kw, SAMPLE_RATE);
    lim_init(&e->lim);
    n3k0_spec_init(&e->spec);
    svf_reset(&e->hpf1);
    svf_reset(&e->hpf2);
    svf_reset(&e->contour);
    svf_reset(&e->body);
    svf_reset(&e->pres);
    svf_reset(&e->air);
    svf_reset(&e->comp_sc_hpf);
    svf_set_highpass(&e->comp_sc_hpf, 120.0, 0.7071, SAMPLE_RATE);
    e->hpf_mode = -1;
    double h12_start = (p->voice_mode == MODE_MASC) ? 6.0 : 10.0;
    e->sf.h12_ema = h12_start;
    e->cep.h12_ema = h12_start;
    e->last_voice_mode = p->voice_mode;

    ps_init(&e->ps, e->low_latency);
    e->backend = (p->pitch_mode == PITCH_OFF) ? BK_CEP : BK_PSOLA;
    e->cep_auto_active = 0;
    e->cep_auto_cnt = 0;
    e->lat_active = (e->backend == BK_CEP) ? 0 : (unsigned)e->ps.lat;
    e->dl_len = (e->backend == BK_CEP) ? e->cep.lat : SF_LAT;
    e->dl_pos = 0;
    memset(e->dl_dry, 0, sizeof(e->dl_dry));
    memset(e->dl_gate, 0, sizeof(e->dl_gate));
    memset(e->dn_dry_ring, 0, sizeof(e->dn_dry_ring));
    e->dn_dry_pos = 0;
    e->last_dn_delay = (p->denoise > 0.001) ? ((p->denoise_mode == 1 && gtcrn_ok) ? GT_LAT : DN_HOP) : 0u;
    e->last_gtcrn_strength = (p->denoise > 0.001 && p->denoise_mode == 1) ? p->denoise : 0.0;
    memset(e->np_dry_delay, 0, sizeof(e->np_dry_delay));
    e->np_dry_pos = 0;
    memset(e->dry_aligned, 0, sizeof(e->dry_aligned));
    for (unsigned i = 0; i < e->lat_active; i++) {
        fifo_push(&e->dry, 0.0f);
        e->flags.d[(e->flags.head + e->flags.count) & FIFO_MASK] = 0;
        e->flags.count++;
    }
    e->latency = e->lat_active + (unsigned)e->dl_len;
    e->sw_phase = 0;
    e->sw_hold = 0;
    e->sw_gain = 1.0;
    e->sm_mute = p->mute ? 0.0 : 1.0;
    e->sm_in = pow(10.0, p->input_gain_db / 20.0);
    e->sm_makeup = pow(10.0, p->makeup_db / 20.0);
    e->sm_wet = p->wet;
    e->byp = p->bypass ? 1.0 : 0.0;
    e->lo_blend = (fabs(e->cur_st) < 0.01 && fabs(e->formant_cur - 1.0) < 0.003) ? 0.0 : 1.0;
    e->applied_st = e->cur_st;
    e->applied_formant = e->formant_cur;
    e->m_in_sq = e->m_in_peak = e->m_out_sq = e->m_peak = 0.0;
    e->m_blocks = 0;
    engine_update_filters(e, p);
}
#endif

static void engine_free(Engine *e) {
#ifndef N3K0_ENGINE_AS_LIB
    rvc_free(&e->rvc);
#endif
    np_free(&e->np);
    gtcrn_free(&e->gtcrn);
#ifdef N3K0_ENGINE_AS_LIB
    pthread_mutex_destroy(&e->inst_lock);
#endif
}

/* in: mono block, out: mono block */
static void engine_process(Engine *e, const float *in, float *out) {
    Params p;
    int dirty, relearn, rvc_cmd = 0;
    char rv_v[1024], rv_v2[1024], rv_c[1024], rv_f[1024], rv_i[1024];
#ifdef N3K0_ENGINE_AS_LIB
    /* Wait-free seqlock pull from external n3k0_dsp_set_param() writers (zero mutex on audio thread) */
    uint32_t s1 = __atomic_load_n(&e->inst_pub_seq, __ATOMIC_ACQUIRE);
    if (s1 != e->inst_audio_seq && (s1 & 1u) == 0u) {
        Params tmp_p;
        n3k0_seqlock_read_words(&tmp_p, e->inst_pub_words, sizeof(Params));
        int tmp_rl = __atomic_load_n(&e->inst_pub_relearn, __ATOMIC_RELAXED);
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        uint32_t s2 = __atomic_load_n(&e->inst_pub_seq, __ATOMIC_RELAXED);
        if (s1 == s2) {
            e->inst_audio = tmp_p;
            e->inst_audio_dirty = 1;
            if (tmp_rl != e->inst_audio_relearn) {
                e->inst_audio_relearn = tmp_rl;
                e->inst_audio_relearn_pending = 1;
            }
            e->inst_audio_seq = s1;
        }
    }
    p = e->inst_audio;
    dirty = e->inst_audio_dirty;
    e->inst_audio_dirty = 0;
    relearn = e->inst_audio_relearn_pending;
    e->inst_audio_relearn_pending = 0;
    (void)rv_v; (void)rv_v2; (void)rv_c; (void)rv_f; (void)rv_i;
#else
#ifdef N3K0_ENGINE_NO_MAIN
    if (e->use_iso_p) {
        p = e->iso_p;
        dirty = e->iso_dirty;
        e->iso_dirty = 0;
        relearn = 0;
        rvc_cmd = 0;
        rv_v[0] = rv_v2[0] = rv_c[0] = rv_f[0] = rv_i[0] = '\0';
    } else
#endif
    {
        pthread_mutex_lock(&g_lock);
        p = g_p;
        dirty = g_dirty;
        g_dirty = 0;
        relearn = g_relearn;
        g_relearn = 0;
        rvc_cmd = g_rvc_cmd;
        if (rvc_cmd == 1) {
            snprintf(rv_v, sizeof(rv_v), "%s", g_rvc_voice);
            snprintf(rv_v2, sizeof(rv_v2), "%s", g_rvc_voice2);
            snprintf(rv_c, sizeof(rv_c), "%s", g_rvc_vec);
            snprintf(rv_f, sizeof(rv_f), "%s", g_rvc_fcpe);
            snprintf(rv_i, sizeof(rv_i), "%s", g_rvc_index);
        }
        g_rvc_cmd = 0;
        pthread_mutex_unlock(&g_lock);
    }
#endif
    if (p.voice_mode != e->last_voice_mode) {
        e->last_voice_mode = p.voice_mode;
        e->spk_cusum = 0.0;
        if (e->spk_xfade > 0) {
            e->spk_xfade = 0;
            tt_recompute(&e->tt);
        }
        /* Preserve the speaker's measured glottal weight (h12_ema) and slew formant smoothly (~85 ms) */
        e->mode_slew = 16;
        e->fast_slew = SAMPLE_RATE / BLOCK_SIZE;
        engine_update_filters(e, &p);
    }
    if (dirty) engine_update_filters(e, &p);
    if (rvc_cmd == 1) {
        rvc_request_load_async2(&e->rvc, rv_v, rv_c, rv_f, rv_i, rv_v2, p.rvc_ep);
    } else if (rvc_cmd == 2) {
        rvc_unload_async(&e->rvc);
    }
    if (relearn) {
        /* manual reset: forget learned pitch, timbre, and vocal weight immediately */
        pt_reset(&e->pt);
        tt_reset(&e->tt);
        e->sf.h12_ema = (p.voice_mode == MODE_MASC) ? 6.0 : 10.0;
        e->cep.h12_ema = e->sf.h12_ema;
        e->spk_cusum = 0.0;
        e->spk_xfade = 0;
        e->relearn_epoch++;
    }

    /* ---- backend: PSOLA for speech, True-Envelope MinPhase Cepstral for singing (pitch off)
     * and optional Zero-PSOLA Cepstral auto-bypass when needed pitch shift ~ 0 st.
     * A switch fades the output out, swaps the path and re-aligns the dry/gate delay, then fades back in. ---- */
    double tgt_peek = target_shift_st(e, &p);
    int want = BK_PSOLA;
    if (p.pitch_mode == PITCH_OFF) {
        want = BK_CEP;
        e->cep_auto_active = 0;
        e->cep_auto_cnt = 0;
    } else if (p.auto_cep && fabs(e->formant_cur - 1.0) > 0.015) {
        int can_enter = (p.pitch_mode == PITCH_FIXED)
                            ? (fabs(p.pitch_st) < 0.05)
                            : (e->pt.ready && e->pt.n_eff >= 60.0 && fabs(tgt_peek) < 0.30);
        int must_exit = (p.pitch_mode == PITCH_FIXED) ? (fabs(p.pitch_st) >= 0.05) : (!e->pt.ready || fabs(tgt_peek) > 0.55);
        if (e->cep_auto_active) {
            if (must_exit) {
                e->cep_auto_active = 0;
                e->cep_auto_cnt = 0;
            }
        } else if (can_enter) {
            if (++e->cep_auto_cnt >= 16 || e->gate_gain < 0.12) {
                e->cep_auto_active = 1;
                e->cep_auto_cnt = 0;
            }
        } else {
            e->cep_auto_cnt = 0;
        }
        want = e->cep_auto_active ? BK_CEP : BK_PSOLA;
    } else {
        e->cep_auto_active = 0;
        e->cep_auto_cnt = 0;
    }
    if (e->sw_phase == 0 && want != e->backend) {
        e->sw_phase = 1;
        if (e->rvc_dsp_skipped) e->sw_gain = 0.0; /* DSP output is already muted under 100% RVC */
    } else if (e->sw_phase == 1 && e->sw_gain <= 1e-9) {
        if (want != e->backend) {
            int prev_bk = e->backend;
            e->backend = want;
            if (want == BK_CEP) {
                if (p.pitch_mode == PITCH_OFF) e->cur_st = 0.0;
                e->contour_st = 0.0;
                e->cep.h12_ema = e->sf.h12_ema;
                cep_reset(&e->cep);
            } else {
                if (prev_bk == BK_CEP) {
                    e->sf.h12_ema = e->cep.h12_ema;
                    sf_reset(&e->sf);
                }
                e->fast_slew = SAMPLE_RATE / BLOCK_SIZE; /* snap briskly back to target pitch after singing */
            }
            unsigned lat = (want == BK_CEP) ? 0 : (unsigned)e->ps.lat;
            e->dl_len = (want == BK_CEP) ? e->cep.lat : SF_LAT;
            memset(e->dl_dry, 0, sizeof(e->dl_dry));
            memset(e->dl_gate, 0, sizeof(e->dl_gate));
            e->dl_pos = 0;
            fifo_set_delay(&e->dry, lat);
            flags_set_delay(&e->flags, lat, &e->win_sum);
            e->lat_active = lat;
            e->latency = lat + (unsigned)e->dl_len;
            e->sw_phase = 2;
            e->sw_hold = e->dl_len + 256;
        } else {
            e->sw_phase = 3; /* toggled back during fade-out: skip unnecessary silence hold */
        }
    }

    /* ---- smooth crossfade after confirmed automatic speaker switch ---- */
    if (!p.auto_formant) {
        if (e->spk_xfade > 0) {
            e->spk_xfade = 0;
            tt_recompute(&e->tt);
        }
        e->spk_cusum = 0.0;
    } else if (e->spk_xfade > 0) {
        const int xf_len = 112; /* ~0.6 s smooth blend, no hard jump */
        e->spk_xfade--;
        double u = 1.0 - (double)e->spk_xfade / xf_len;
        if (e->tt.ready) e->tt.est_log2 = e->spk_xf_from_gm + u * (e->spk_xf_to_gm - e->spk_xf_from_gm);
        e->sf.h12_ema = e->spk_xf_from_h12 + u * (e->spk_xf_to_h12 - e->spk_xf_from_h12);
        e->cep.h12_ema = e->sf.h12_ema;
        if (e->spk_xfade == 0) tt_recompute(&e->tt);
    }

    /* ---- timbre (formant) target, confidence-adaptive slew + deadband ---- */
    double ftgt = formant_target(e, &p);
    if (e->mode_slew > 0) {
        double fstep = 0.04; /* ~85 ms clickless ramp across a voice-mode flip */
        e->formant_cur += clampd(ftgt - e->formant_cur, -fstep, fstep);
        e->mode_slew--;
    } else if (!p.auto_formant) {
        e->formant_cur = ftgt; /* manual slider: follow immediately */
    } else {
        double fdiff = ftgt - e->formant_cur;
        double fdead = (e->tt.conf > 0.75 && e->spk_xfade == 0) ? 0.006 : 0.0;
        if (fabs(fdiff) > fdead) {
            double frate = (e->fast_slew > 0 || e->spk_xfade > 0 || e->tt.conf < 0.6) ? 0.16 : 0.05;
            double fstep = frate * BLOCK_SIZE / SAMPLE_RATE;
            e->formant_cur += clampd(fdiff, -fstep, fstep);
        }
    }
    if (fabs(e->formant_cur - e->contour_formant) > 0.01) engine_update_filters(e, &p);

    /* ---- pitch shift target, confidence-adaptive slew + deadband ---- */
    if (e->pt.ready && !e->was_ready) e->fast_slew = SAMPLE_RATE / BLOCK_SIZE; /* 1 s quick settle */
    e->was_ready = e->pt.ready;
    double tgt = target_shift_st(e, &p);
    double diff = tgt - e->cur_st;
    double pdead = (p.pitch_mode == PITCH_AUTO && e->pt.n_eff >= 150.0 && e->fast_slew == 0 && e->spk_xfade == 0)
                       ? 0.20
                       : 0.0;
    if (fabs(diff) > pdead) {
        const double rate = (e->fast_slew > 0 || e->spk_xfade > 0) ? 18.0 : (e->pt.n_eff < 80.0 ? 8.0 : 2.5);
        const double max_step = rate * BLOCK_SIZE / SAMPLE_RATE;
        e->cur_st += clampd(diff, -max_step, max_step);
        if (fabs(e->cur_st - tgt) < 1e-6) e->cur_st = tgt;
    }
    if (e->fast_slew > 0) e->fast_slew--;

    /* ---- intonation: expand the melody around the speaker's own average (female speech uses a
     * wider semitone range); smoothed per block, decays to neutral in unvoiced gaps ---- */
    double ctgt = 0.0;
    /* weight: only voices that are being shifted noticeably get contour shaping */
    const double iw = clampd(fabs(e->cur_st) / 3.0, 0.0, 1.0);
    if (e->backend == BK_PSOLA) {
        /* PSOLA applies the contour per pitch period (see ps_synth) */
        if (p.pitch_mode != PITCH_AUTO) {
            e->ps.contour_sm = 0.0;
            e->contour_st = 0.0;
        } else {
            e->contour_st = e->ps.contour_sm;
        }
        e->applied_st = e->cur_st;
        e->applied_formant = e->formant_cur;
    } else {
        if (p.pitch_mode == PITCH_AUTO && e->pt.ready && e->pt.f0_med > 0.0 && fabs(p.intonation - 1.0) > 1e-3 &&
            iw > 0.0) {
            double dev = clampd(12.0 * (log2(e->pt.f0_med) - e->pt.est_log2), -8.0, 8.0);
            /* rise-biased: rises are expanded fully, dips only slightly (expanding the low parts of
             * the melody pulls it back toward the male range; feminine intonation is "more upward") */
            double k = p.intonation - 1.0;
            if (p.voice_mode == MODE_MASC && p.intonation < 1.0)
                ctgt = clampd(iw * (dev > 0.0 ? k * dev : 0.5 * k * dev), -4.0, 4.0);
            else
                ctgt = clampd(iw * (dev > 0.0 ? k * dev : 0.3 * k * dev), -4.0, 4.0);
            e->contour_st += 0.25 * (ctgt - e->contour_st);
        } else {
            e->contour_st *= 0.85;
            if (fabs(e->contour_st) < 1e-4) e->contour_st = 0.0;
        }
        double total_st = e->cur_st + e->contour_st;
        e->applied_st = total_st;
        e->applied_formant = e->formant_cur;
    }

    /* ---- gate threshold: manual or following the measured noise floor ---- */
    if (p.auto_gate && e->nf_n >= 94) e->gate_thr_db = clampd(e->noise_db + 12.0, -72.0, -32.0);
    else e->gate_thr_db = p.gate_db;

    /* ---- input stage ---- */
    float *mono = e->w_mono;
    float *raw_mono = e->w_raw;
    const double tgt_in = pow(10.0, p.input_gain_db / 20.0);
    const double open_thr = pow(10.0, e->gate_thr_db / 20.0);
    const double close_thr = open_thr * 0.63; /* 4 dB hysteresis */
    const int gate_on = p.auto_gate || p.gate_db > -89.5;
    const double det_c = exp(-1.0 / (0.010 * SAMPLE_RATE));
    double blk_sq = 0.0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        e->sm_in += 0.002 * (tgt_in - e->sm_in);
        double x = isfinite(in[i]) ? (double)in[i] : 0.0;
        double m = svf_run(&e->hpf2, svf_run(&e->hpf1, x * e->sm_in));
        mono[i] = (float)m;
        raw_mono[i] = (float)m;
        if (fabs(m) > e->m_in_peak) e->m_in_peak = fabs(m);
    }
    /* Optional 2-tier pre-PSOLA denoiser:
     *   mode 0 = Pure-DSP 22-band Bark MMSE-LSA (5.33 ms)
     *   mode 1 = Bundled Neural Studio GTCRN (524 KB ONNX, ~2% CPU, 27.2 ms, kills keyboards & reverb!)
     * Raw un-denoised audio is stored in dn_dry_ring so bypass=1 & dry recordings stay 100% pure!
     * Mid-stream toggles and async GTCRN load completions pre-prime from dn_dry_ring and apply a
     * 5.33 ms raised-cosine crossfade so there is zero silence gap and zero step click. */
    unsigned prev_dn_delay = e->last_dn_delay;
    unsigned dn_delay = 0;
    int gtcrn_avail = __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE);
    int was_gtcrn = (gtcrn_avail && e->gtcrn.active);
    int was_bark = e->dn.active;
    int want_gtcrn = 0;
    if (p.denoise > 0.001 && p.denoise_mode == 1) {
        if (!e->gtcrn_tried) {
            e->gtcrn_tried = 1;
#ifdef N3K0_ENGINE_NO_MAIN
            int is_off_dn = e->use_iso_p;
#else
            int is_off_dn = g_offline;
#endif
            if (is_off_dn) gtcrn_init(&e->gtcrn);
            else gtcrn_start_load_async(&e->gtcrn);
            gtcrn_avail = __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE);
        }
        want_gtcrn = gtcrn_avail;
    }

    if (want_gtcrn) {
        if (!was_gtcrn && e->dn_dry_pos > 0u) {
            /* Mid-stream activation (toggle or async model load): save outgoing path, prime GTCRN, crossfade */
            float prev_out[BLOCK_SIZE];
            memcpy(prev_out, mono, sizeof(prev_out));
            if (was_bark) {
                dn_process(&e->dn, prev_out, BLOCK_SIZE,
                           e->last_bark_strength > 0.001 ? e->last_bark_strength : p.denoise);
                dn_reset(&e->dn);
            }
            gtcrn_prime(&e->gtcrn, e->dn_dry_ring, e->dn_dry_pos);
            gtcrn_process(&e->gtcrn, mono, BLOCK_SIZE, p.denoise);
            for (int i = 0; i < BLOCK_SIZE; i++) {
                float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
                mono[i] = (1.0f - w) * prev_out[i] + w * mono[i];
            }
        } else {
            if (was_bark) dn_reset(&e->dn);
            gtcrn_process(&e->gtcrn, mono, BLOCK_SIZE, p.denoise);
        }
        e->last_gtcrn_strength = p.denoise;
        dn_delay = GT_LAT;
    } else if (p.denoise > 0.001) {
        float prev_out[BLOCK_SIZE];
        int xfade = (!was_bark && e->dn_dry_pos > 0u);
        if (xfade) {
            memcpy(prev_out, mono, sizeof(prev_out));
            if (was_gtcrn) {
                gtcrn_process(&e->gtcrn, prev_out, BLOCK_SIZE,
                              e->last_gtcrn_strength > 0.001 ? e->last_gtcrn_strength : p.denoise);
            }
            dn_prime(&e->dn, e->dn_dry_ring, e->dn_dry_pos, p.denoise);
        }
        if (gtcrn_avail && (e->gtcrn.active || e->gtcrn.dirty_state)) gtcrn_reset(&e->gtcrn);
        dn_process(&e->dn, mono, BLOCK_SIZE, p.denoise);
        if (xfade) {
            for (int i = 0; i < BLOCK_SIZE; i++) {
                float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
                mono[i] = (1.0f - w) * prev_out[i] + w * mono[i];
            }
        }
        e->last_bark_strength = p.denoise;
        dn_delay = DN_HOP;
    } else {
        if ((was_gtcrn || was_bark) && e->dn_dry_pos > 0u) {
            float prev_out[BLOCK_SIZE];
            memcpy(prev_out, mono, sizeof(prev_out));
            if (was_gtcrn) {
                gtcrn_process(&e->gtcrn, prev_out, BLOCK_SIZE,
                              e->last_gtcrn_strength > 0.001 ? e->last_gtcrn_strength : 1.0);
                gtcrn_reset(&e->gtcrn);
            } else {
                dn_process(&e->dn, prev_out, BLOCK_SIZE,
                           e->last_bark_strength > 0.001 ? e->last_bark_strength : 1.0);
                dn_reset(&e->dn);
            }
            for (int i = 0; i < BLOCK_SIZE; i++) {
                float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
                mono[i] = (1.0f - w) * prev_out[i] + w * mono[i];
            }
        } else {
            if (gtcrn_avail && (e->gtcrn.active || e->gtcrn.dirty_state)) gtcrn_reset(&e->gtcrn);
            if (was_bark) dn_reset(&e->dn);
        }
    }
    int xfade_dry = (e->dn_dry_pos > 0u && dn_delay != prev_dn_delay);
    e->last_dn_delay = dn_delay;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        e->dn_dry_ring[e->dn_dry_pos & 2047] = raw_mono[i];
        float raw_al = e->dn_dry_ring[(e->dn_dry_pos - dn_delay) & 2047];
        if (xfade_dry) {
            float old_al = e->dn_dry_ring[(e->dn_dry_pos - prev_dn_delay) & 2047];
            float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
            raw_al = (1.0f - w) * old_al + w * raw_al;
        }
        e->dn_dry_pos++;

        double m = (double)mono[i];
        e->m_in_sq += (double)raw_mono[i] * (double)raw_mono[i];
        blk_sq += m * m;
        tt_feed(&e->tt, m);

        e->det_env = det_c * e->det_env + (1.0 - det_c) * m * m;
        double r = sqrt(e->det_env);
        if (!gate_on) e->det_open = 1;
        else if (e->det_open && r < close_thr) e->det_open = 0;
        else if (!e->det_open && r > open_thr) e->det_open = 1;

        fifo_push(&e->dry, raw_al);
        e->rvc_dry_ring[e->rvc_dry_pos & RVC_OUT_MASK] = raw_al;
        e->rvc_dry_pos++;
        FlagFifo *f = &e->flags;
        if (f->count < FIFO_CAP) {
            f->d[(f->head + f->count) & FIFO_MASK] = (uint8_t)e->det_open;
            f->count++;
        }
    }
    /* (Pitch & Timbre analysis runs right after ps_run so both share PSOLA's Viterbi F0 & quality gate.) */

    /* noise floor: 10th percentile of 512-sample (~10.7 ms) block levels over the last ~8 s */
    e->nf_pair_sq += blk_sq;
    if (++e->nf_sub >= 2) {
        e->nf_sub = 0;
        e->nf_hist[e->nf_pos] = (float)(10.0 * log10(e->nf_pair_sq / (BLOCK_SIZE * 2) + 1e-12));
        e->nf_pair_sq = 0.0;
        e->nf_pos = (e->nf_pos + 1) % 750;
        if (e->nf_n < 750) e->nf_n++;
        if (++e->nf_tick >= 47 && e->nf_n >= 94) {
            e->nf_tick = 0;
            float *a = e->w_sorted;
            memcpy(a, e->nf_hist, sizeof(float) * (size_t)e->nf_n);
            /* O(N) iterative quickselect for 10th percentile (eliminates O(N^2) RT spike) */
            int lo = 0, hi = e->nf_n - 1, kth = e->nf_n / 10;
            while (lo < hi) {
                int mid = lo + ((hi - lo) >> 1);
                float piv = a[mid];
                int i = lo, j = hi;
                while (i <= j) {
                    while (a[i] < piv) i++;
                    while (a[j] > piv) j--;
                    if (i <= j) {
                        float tmp = a[i]; a[i] = a[j]; a[j] = tmp;
                        i++; j--;
                    }
                }
                if (kth <= j) hi = j;
                else if (kth >= i) lo = i;
                else break;
            }
            e->noise_db = a[kth];
        }
    }

    /* speech path (always analysed: it also feeds the pitch display and is ready for a switch) */
    float *psout = e->w_psout;
    ps_push(&e->ps, mono, BLOCK_SIZE);
    PsCtl pc = {
        .formant = e->formant_cur,
        .st = (p.pitch_mode == PITCH_OFF) ? 0.0 : e->cur_st,
        .intonation = p.intonation,
        .est_log2 = e->pt.est_log2,
        .iw = iw,
        .hnm = p.hnm,
        .inton_on = p.pitch_mode == PITCH_AUTO && e->pt.ready && fabs(p.intonation - 1.0) > 1e-3 && iw > 0.0,
        .voice_mode = p.voice_mode,
    };
    ps_run(&e->ps, &pc);
    ps_pull(&e->ps, psout, BLOCK_SIZE);

    /* ---- Adaptation pipeline fed by Psola's committed Viterbi frames ---- */
    const double snr_min_rms = (e->nf_n >= 94)
                                   ? fmax(pow(10.0, (e->noise_db + 18.0) / 20.0), 0.0025)
                                   : fmax(open_thr * 0.8, 0.0025);
    const int pt_freeze = (p.pitch_mode != PITCH_AUTO) && !(p.rvc_enable && p.rvc_auto_pitch);
    int block_qok = 0;
    double block_f0 = 0.0;
    int64_t block_idx = -1;
    while (e->pt_last_com < e->ps.n_com) {
        int64_t idx = e->pt_last_com;
        int fi = (int)(idx % PS_FRING);
        double f0 = e->ps.f0c[fi];
        double rf = e->ps.rfc[fi];
        double rms = e->ps.rmsc[idx % PS_HIST];
        if (f0 > 0.0) e->pt_voiced_streak++;
        else e->pt_voiced_streak = 0;
        double slope_st = (f0 > 0.0 && e->prev_ps_f0 > 0.0) ? fabs(12.0 * log2(f0 / e->prev_ps_f0)) : 99.0;
        int qok = e->det_open && f0 >= PT_LO_HZ && f0 < PT_HI_HZ && rf >= 0.65 && rms >= snr_min_rms &&
                  e->pt_voiced_streak >= 6 && slope_st <= 1.5;
        pt_feed_frame(&e->pt, f0, rf, qok, pt_freeze);
        if (qok) {
            block_qok = 1;
            block_f0 = f0;
            block_idx = idx;
        }
        e->prev_ps_f0 = f0;
        e->pt_last_com++;
    }
    if (++e->tt_tick >= 4) {
        e->tt_tick = 0;
        if (p.auto_formant && e->spk_xfade == 0 && block_qok && block_f0 > 0.0 && block_idx >= 0) {
            /* Align LPC window to the accepted committed frame center */
            double center = ps_center(block_idx);
            int delay = (int)clampd((double)e->ps.n_in - center - TT_N * TT_DECIM * 0.5, 0.0,
                                    (double)(TT_BUF - TT_N - 4) * TT_DECIM);
            tt_analyze(&e->tt, block_f0, delay);
        }
    }
    /* Dual-timescale joint speaker-change detection (pitch + VTL must agree; immune to laughs/falsetto) */
    if (block_qok && (!pt_freeze || p.auto_formant) && e->spk_xfade == 0) {
        int pt_ready_probe = !pt_freeze && e->pt.ready && e->pt.probe_n >= 40.0;
        int tt_ready_probe = p.auto_formant && e->tt.ready && e->tt.probe_n >= 8.0;
        double df0 = pt_ready_probe ? (e->pt.probe_log2 - e->pt.est_log2) : 0.0;
        double dgm = tt_ready_probe ? (e->tt.probe_log2 - e->tt.est_log2) : 0.0;
        int same_dir = (df0 * dgm > 0.0);
        double evidence = 0.0;
        if (pt_ready_probe && tt_ready_probe) {
            if (fabs(df0) >= 0.45 && fabs(dgm) >= 0.08 && same_dir)
                evidence = 1.6; /* classic speaker swap (e.g. male <-> female, including ~1 octave!) */
            else if (fabs(dgm) >= 0.24)
                evidence = 1.0; /* massive sustained VTL shift even at similar pitch */
        } else if (tt_ready_probe && fabs(dgm) >= 0.24) {
            evidence = 1.0;
        } else if (pt_ready_probe && fabs(df0) >= 0.85) {
            evidence = 0.6; /* pitch-only mode: require longer sustained jump */
        }
        if (evidence > 0.0) e->spk_cusum += evidence;
        else e->spk_cusum = fmax(0.0, e->spk_cusum - 0.5);

        if (e->spk_cusum >= 160.0) { /* ~0.55-1.4 s of sustained clean voiced speech */
            e->spk_cusum = 0.0;
            e->spk_sw_count++;
            if (pt_ready_probe) pt_seed_hist(&e->pt, e->pt.probe_log2, 45.0);
            if (tt_ready_probe) {
                double from_gm = e->tt.est_log2, to_gm = e->tt.probe_log2;
                tt_seed_bins(&e->tt, to_gm, 4.0);
                e->tt.est_log2 = from_gm; /* crossfade smoothly instead of snapping */
                e->spk_xf_from_gm = from_gm;
                e->spk_xf_to_gm = to_gm;
                e->spk_xf_from_h12 = (e->backend == BK_CEP) ? e->cep.h12_ema : e->sf.h12_ema;
                e->spk_xf_to_h12 = (p.voice_mode == MODE_MASC) ? 6.0 : 10.0;
                e->spk_xfade = 112;
            }
            e->fast_slew = SAMPLE_RATE / BLOCK_SIZE;
        }
    } else if (e->spk_cusum > 0.0 && e->det_open) {
        e->spk_cusum = fmax(0.0, e->spk_cusum - 0.1);
    }

    /* ---- output stage ---- */
    const double tgt_mk = pow(10.0, p.makeup_db / 20.0);
    const double lo_tgt = (fabs(e->applied_st) < 0.01 && fabs(e->formant_cur - 1.0) < 0.003) ? 0.0 : 1.0;
    const double comp_att = exp(-1.0 / (0.008 * SAMPLE_RATE));
    const double comp_rel = exp(-1.0 / (0.120 * SAMPLE_RATE));
    const double g_att = exp(-1.0 / (0.004 * SAMPLE_RATE));
    const double g_rel = exp(-1.0 / (0.080 * SAMPLE_RATE));
    const double g_floor = pow(10.0, -40.0 / 20.0);
    const int hold_len = (int)(0.150 * SAMPLE_RATE);
    const double ceil_lin = pow(10.0, -0.5 / 20.0);
    const double ratio = 1.0 + 2.0 * p.comp;          /* 1:1 .. 3:1 */
    const double thr_db = -24.0;
    const double knee_db = 8.0;
    const double lvl_target = p.auto_level ? pow(10.0, e->lvl_gain_db / 20.0) : 1.0;

    /* pass 1: align dry/gate delay + speech blend */
    double *vbs = e->w_vbs, *vsf = e->w_vsf, *dryb = e->w_dryb, *gateb = e->w_gateb;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double dry = fifo_pop(&e->dry);

        /* look-ahead window over detector flags [k, k + GATE_LOOKAHEAD] */
        FlagFifo *f = &e->flags;
        if (e->backend == BK_CEP) {
            int flg = 0;
            if (f->count > 0) {
                flg = f->d[f->head];
                f->head = (f->head + 1) & FIFO_MASK;
                f->count--;
            }
            if (flg > 0) e->hold = hold_len;
            else if (e->hold > 0) e->hold--;
            double g_tgt = (flg > 0 || e->hold > 0) ? 1.0 : g_floor;
            double gc = g_tgt > e->gate_gain ? g_att : g_rel;
            e->gate_gain = gc * e->gate_gain + (1.0 - gc) * g_tgt;

            /* Singing / 0 st: pure phase-exact input into single-pass True-Envelope cepstral shifter */
            vbs[i] = (double)mono[i];
            dryb[i] = e->dl_dry[e->dl_pos];
            e->dl_dry[e->dl_pos] = dry;
            /* cep.lat >= 768 > GATE_LOOKAHEAD (480): reading (dl_pos + GATE_LOOKAHEAD) % dl_len
             * yields g[t - dl_len + GATE_LOOKAHEAD], i.e. exact 10 ms look-ahead with zero extra latency */
            int gp = (e->dl_pos + GATE_LOOKAHEAD) % e->dl_len;
            gateb[i] = e->dl_gate[gp];
            e->dl_gate[e->dl_pos] = e->gate_gain;
            e->dl_pos = (e->dl_pos + 1) % e->dl_len;
        } else {
            if (f->count > 0) {
                e->win_sum -= f->d[f->head];
                f->head = (f->head + 1) & FIFO_MASK;
                f->count--;
                if (f->count > GATE_LOOKAHEAD) e->win_sum += f->d[(f->head + GATE_LOOKAHEAD) & FIFO_MASK];
            }
            if (e->win_sum < 0) e->win_sum = 0;
            if (e->win_sum > 0) e->hold = hold_len;
            else if (e->hold > 0) e->hold--;
            double g_tgt = (e->win_sum > 0 || e->hold > 0) ? 1.0 : g_floor;
            double gc = g_tgt > e->gate_gain ? g_att : g_rel;
            e->gate_gain = gc * e->gate_gain + (1.0 - gc) * g_tgt;

            e->lo_blend += 0.003 * (lo_tgt - e->lo_blend);
            /* PSOLA: HNM-split or full-band shifted speech */
            vbs[i] = e->lo_blend * psout[i] + (1.0 - e->lo_blend) * dry;

            /* delay dry and gate by SF_LAT */
            dryb[i] = e->dl_dry[e->dl_pos];
            gateb[i] = e->dl_gate[e->dl_pos];
            e->dl_dry[e->dl_pos] = dry;
            e->dl_gate[e->dl_pos] = e->gate_gain;
            e->dl_pos = (e->dl_pos + 1) % e->dl_len;
        }
    }

    /* Optional RVC v2 ONNX Persona Mode (per-sample clickless crossfade + exit OLA pre-roll) */
    float *rvcout = e->w_rvcout;
    float *rvcmix = e->w_rvcmix;
    double rvc_sil = (e->nf_n >= 94) ? fmax(pow(10.0, (e->noise_db + 8.0) / 20.0), 0.0008) : 0.0008;
    if (!p.auto_gate && gate_on) rvc_sil = fmax(rvc_sil, open_thr * 0.5);
    int rvc_ready_now = __atomic_load_n(&e->rvc.ready, __ATOMIC_ACQUIRE);
    int rvc_qms_now = rvc_quantize_chunk_ms(p.rvc_chunk_ms);
    int rvc_exiting = (!p.rvc_enable || !rvc_ready_now ||
                       e->rvc.pending_chunk_ms != 0 ||
                       (e->rvc.active_chunk_ms != rvc_qms_now && e->rvc.mix > 1e-6));
    if (e->rvc_dsp_skipped && rvc_exiting && e->rvc_dsp_preroll <= 0) {
        e->rvc_dsp_preroll = e->dl_len + BLOCK_SIZE;
    } else if (!rvc_exiting) {
        if (e->rvc_dsp_preroll > 0) e->rvc_dsp_skipped = 0;
        e->rvc_dsp_preroll = 0;
    }
    int dsp_preroll_hold = (e->rvc_dsp_preroll > 0);
    RvcCtl rctl = {
        .enable = p.rvc_enable,
        .pitch_st = p.rvc_pitch_st,
        .protect = p.rvc_protect,
        .index_rate = p.rvc_index_rate,
        .rms_mix = p.rvc_rms_mix,
        .chunk_ms = p.rvc_chunk_ms,
        .ep_pref = p.rvc_ep,
        .sid = p.rvc_sid,
        .auto_pitch = p.rvc_auto_pitch,
        .target_hz = p.target_hz,
        .speaker_f0 = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0,
        .low_latency = e->low_latency,
        .silence_thr = rvc_sil,
        .morph = p.rvc_morph,
        .dsp_preroll_hold = dsp_preroll_hold,
    };
    int rvc_running = rvc_process(&e->rvc, mono, rvcout, rvcmix, BLOCK_SIZE, e->ps.last_f0, &rctl);
    e->rvc_active_last = rvc_running;
    int full_rvc = rvc_running && !dsp_preroll_hold && (rvcmix[0] >= 0.999f) && (rvcmix[BLOCK_SIZE - 1] >= 0.999f);

    /* source-filter / cepstral stage (skipped + state-cleared when RVC Persona is at full 100% mix) */
    double gci_step = (e->backend == BK_PSOLA && e->ps.last_Tout > 20.0) ? (2.0 * M_PI / e->ps.last_Tout) : 0.0;
    double gci_phase = 0.0;
    if (gci_step > 0.0) {
        double off = (double)e->ps.n_emit - (double)(BLOCK_SIZE + SF_LAT) - e->ps.last_gci_t;
        gci_phase = fmod(off * gci_step, 2.0 * M_PI);
        if (gci_phase < 0.0) gci_phase += 2.0 * M_PI;
    }
    double tilt = (p.voice_mode == MODE_MASC) ? (1.0 * p.light) : (-2.0 * p.light);
    SFCtl sc = {
        .formant = e->formant_cur,
        .warp = p.warp,
        .light = p.light,
        .h1_target = (p.voice_mode == MODE_MASC) ? 2.0 : 12.0,
        .breath = p.breath,
        .fric = p.fric,
        .min_rms = 0.5 * open_thr,
        .adapt_light = p.auto_formant,
        .voice_mode = p.voice_mode,
        .f1 = e->tt.last_f1,
        .b1 = e->tt.last_b1,
        .f2 = e->tt.last_f2,
        .b2 = e->tt.last_b2,
        .vtl_scale = e->tt.ready ? (pow(2.0, e->tt.est_log2) / REF_MALE_GM) : 1.0,
        .gci_phase = gci_phase,
        .gci_step = gci_step,
        .use_gci_sync = (e->backend == BK_PSOLA && gci_step > 0.0),
        .use_minph = 1,
        .tilt_db_oct = tilt,
        .track_voicing = p.auto_level,
        .spec = p.spec_enable ? &e->spec : NULL,
    };
    if (full_rvc) {
        if (!e->rvc_dsp_skipped) {
            /* Clear DSP + FlashSR buffers once while hidden behind 100% RVC (zero audible dip) */
            sf_reset(&e->sf);
            cep_reset(&e->cep);
            np_reset_state(&e->np);
            svf_reset(&e->contour);
            svf_reset(&e->body);
            svf_reset(&e->pres);
            svf_reset(&e->air);
            svf_reset(&e->comp_sc_hpf);
            deesser_reset(&e->deess);
            e->comp_env = 0.0;
            e->comp_gr_db = 0.0;
            e->rvc_dsp_skipped = 1;
        }
        if (p.spec_enable) {
            for (int b = 0; b < N3K0_SPEC_BANDS; b++) {
                e->spec.pre_db[b] = e->spec.pre_db[b] * 0.90f - 9.0f;
                if (e->spec.pre_db[b] < -90.0f) e->spec.pre_db[b] = -90.0f;
                e->spec.post_db[b] = e->spec.post_db[b] * 0.90f - 9.0f;
                if (e->spec.post_db[b] < -90.0f) e->spec.post_db[b] = -90.0f;
            }
        }
        memset(vsf, 0, sizeof(double) * BLOCK_SIZE);
    } else {
        if (e->rvc_dsp_preroll > 0) {
            e->rvc_dsp_preroll -= BLOCK_SIZE;
            if (e->rvc_dsp_preroll <= 0) {
                e->rvc_dsp_preroll = 0;
                e->rvc_dsp_skipped = 0;
            }
        } else {
            e->rvc_dsp_skipped = 0;
        }
        if (e->backend == BK_CEP) {
            cep_process(&e->cep, vbs, vsf, &sc);
            e->applied_st = 0.0;
            e->applied_formant = e->formant_cur;
        } else {
            sf_process(&e->sf, vbs, vsf, &sc);
        }
    }

    /* pass 2: TPT-SVF tone EQ, dynamic split-band de-esser, sidechain-HPF comp, K-weighted LUFS,
     * FlashSR on Pure-DSP branch BEFORE RVC crossfade, click-free dry_aligned, A/B bypass, limiter */
    if (!full_rvc) {
        for (int i = 0; i < BLOCK_SIZE; i++) {
            double v = vsf[i];
            v = svf_run(&e->contour, v);
            v = svf_run(&e->body, v);
            v = svf_run(&e->pres, v);
            v = svf_run(&e->air, v);
            e->w_vbuf[i] = v;
        }
        deesser_block(&e->deess, e->w_vbuf, BLOCK_SIZE, p.sib_db, e->formant_cur, p.voice_mode, SAMPLE_RATE);
    }
    unsigned rvc_dlat = (unsigned)(e->rvc.latency_samples > 0 ? e->rvc.latency_samples : 1);
    if (rvc_dlat >= RVC_OUT_CAP - BLOCK_SIZE) rvc_dlat = RVC_OUT_CAP - BLOCK_SIZE - 1;
    double byp_arr[BLOCK_SIZE];
    double blk_gr_min = 0.0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double dry = dryb[i];
        double gate = gateb[i];
        e->sm_makeup += 0.002 * (tgt_mk - e->sm_makeup);
        e->sm_wet += 0.002 * (p.wet - e->sm_wet);
        e->byp += 0.002 * ((p.bypass ? 1.0 : 0.0) - e->byp);
        byp_arr[i] = e->byp;

        if (rvc_running) {
            unsigned ridx = (e->rvc_dry_pos - (unsigned)(BLOCK_SIZE - i) - rvc_dlat) & RVC_OUT_MASK;
            double rdry = (double)e->rvc_dry_ring[ridx];
            double rv = (double)rvcout[i] * e->sm_makeup;
            e->w_yrvc[i] = (float)(e->sm_wet * rv + (1.0 - e->sm_wet) * rdry);
            e->w_rvc_dry[i] = (float)rdry;
        }

        if (full_rvc) {
            e->w_ydsp[i] = 0.0f;
            e->w_dsp_dry[i] = 0.0f;
            if (e->sw_phase == 1) {
                e->sw_gain = 0.0;
            } else if (e->sw_phase == 2) {
                e->sw_gain = 0.0;
                if (--e->sw_hold <= 0) {
                    e->sw_gain = 1.0;
                    e->sw_phase = 0;
                }
            } else if (e->sw_phase == 3) {
                e->sw_gain = 1.0;
                e->sw_phase = 0;
            }
        } else {
            double v = e->w_vbuf[i];

            /* soft-knee "optical" compressor with 120 Hz sidechain HPF (prevents plosive pumping) */
            if (p.comp > 0.001) {
                double av = fabs(svf_run(&e->comp_sc_hpf, v));
                double cc = av > e->comp_env ? comp_att : comp_rel;
                e->comp_env = cc * e->comp_env + (1.0 - cc) * av;
                double env_db = 20.0 * log10(e->comp_env + 1e-9);
                double over = env_db - thr_db, gr = 0.0;
                if (2.0 * over > knee_db) gr = over * (1.0 / ratio - 1.0);
                else if (2.0 * fabs(over) <= knee_db) {
                    double t = over + knee_db / 2.0;
                    gr = (1.0 / ratio - 1.0) * t * t / (2.0 * knee_db);
                }
                if (gr < blk_gr_min) blk_gr_min = gr;
                v *= pow(10.0, (gr + 3.0 * p.comp) / 20.0);
            }

            v *= e->sm_makeup;
            if (gate > 0.5) {
                double vk = kw_run(&e->kw, v);
                e->lvl_acc += vk * vk;
                e->lvl_n++;
            }
            e->lvl_sm += 0.0005 * (lvl_target - e->lvl_sm);
            v *= e->lvl_sm;
            double y_dsp = e->sm_wet * v + (1.0 - e->sm_wet) * dry;
            y_dsp *= gate;

            /* backend switch: fade out, hold silence while the new path settles, fade in */
            if (e->sw_phase == 1) {
                e->sw_gain = fmax(0.0, e->sw_gain - 1.0 / 512.0);
            } else if (e->sw_phase == 2) {
                e->sw_gain = 0.0;
                if (--e->sw_hold <= 0) e->sw_phase = 3;
            } else if (e->sw_phase == 3) {
                e->sw_gain += 1.0 / 512.0;
                if (e->sw_gain >= 1.0) {
                    e->sw_gain = 1.0;
                    e->sw_phase = 0;
                }
            }
            e->w_ydsp[i] = (float)(y_dsp * e->sw_gain);
            e->w_dsp_dry[i] = (float)(dry * e->sw_gain);
        }
    }
    e->comp_gr_db = 0.70 * e->comp_gr_db + 0.30 * blk_gr_min;

    /* Apply FlashSR Neural Polish ONLY to Pure-DSP branch BEFORE blending with RVC Persona
     * (eliminates double crossfade & silence dip on RVC <-> FlashSR transitions). */
    double np_mix_0 = e->np.mix;
    if (!full_rvc) {
        np_process(&e->np, e->w_ydsp, BLOCK_SIZE, p.neural_polish, p.voice_mode);
    }
    double np_mix_1 = e->np.mix;
    {
        int np_dlen = __atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE);
        if (np_dlen < 1) np_dlen = 1;
        if (np_dlen > NP_LAT_PIPE) np_dlen = NP_LAT_PIPE;
        int np_avail_now = __atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE);
        for (int i = 0; i < BLOCK_SIZE; i++) {
            float d_in = full_rvc ? 0.0f : e->w_dsp_dry[i];
            float d_del = e->np_dry_delay[e->np_dry_pos];
            e->np_dry_delay[e->np_dry_pos] = d_in;
            if (++e->np_dry_pos >= np_dlen) e->np_dry_pos = 0;
            float d_dsp = d_in;
            if (!full_rvc && np_avail_now) {
                double m_np = np_mix_0 + (np_mix_1 - np_mix_0) * ((double)(i + 1) / (double)BLOCK_SIZE);
                if (m_np >= 1.0 - 1e-6) {
                    d_dsp = d_del;
                } else if (m_np > 1e-6) {
                    double g_dry = m_np < 0.5 ? (1.0 - 2.0 * m_np) : 0.0;
                    double g_hyb = m_np > 0.5 ? (2.0 * m_np - 1.0) : 0.0;
                    d_dsp = (float)(g_hyb * (double)d_del + g_dry * (double)d_in);
                }
            }
            double y_sig, d_al;
            if (full_rvc) {
                y_sig = (double)e->w_yrvc[i];
                d_al = (double)e->w_rvc_dry[i];
            } else if (rvc_running) {
                double m = (double)rvcmix[i];
                y_sig = (1.0 - m) * (double)e->w_ydsp[i] + m * (double)e->w_yrvc[i];
                d_al = (1.0 - m) * (double)d_dsp + m * (double)e->w_rvc_dry[i];
            } else {
                y_sig = (double)e->w_ydsp[i];
                d_al = (double)d_dsp;
            }
            e->dry_aligned[i] = (float)d_al;
            double b = byp_arr[i];
            if (b > 1e-6) {
                y_sig = (1.0 - b) * y_sig + b * d_al;
            }
            if (!isfinite(y_sig)) y_sig = 0.0;
            out[i] = (float)y_sig;
        }
    }
    const double lim_rel = exp(-1.0 / (0.065 * SAMPLE_RATE));
    const double mute_tgt = p.mute ? 0.0 : 1.0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double y = isfinite(out[i]) ? (double)out[i] : 0.0;
        /* Low-THD 4x Catmull-Rom inter-sample true-peak envelope limiter (-0.5 dBTP) */
        y = lim_run(&e->lim, y, ceil_lin, lim_rel);
        e->sm_mute += 0.012 * (mute_tgt - e->sm_mute);
        if (e->sm_mute < 0.9999) y *= e->sm_mute;
        out[i] = (float)y;
        e->m_out_sq += y * y;
        if (fabs(y) > e->m_peak) e->m_peak = fabs(y);
    }
    /* leveller: steer voiced output RMS toward -20 dBFS with ±1.5 dB deadband and gentle 1.2 dB/s slew */
    int lvl_voiced = (e->backend == BK_CEP) ? e->cep.voiced : e->sf.voiced;
    if (p.auto_level && e->lvl_n >= BLOCK_SIZE / 2 && lvl_voiced) {
        double lvl = 10.0 * log10(e->lvl_acc / e->lvl_n + 1e-12);
        e->lvl_db = lvl;
        double err = (-20.0 - lvl) - e->lvl_gain_db;
        if (fabs(err) > 1.5) {
            double eff = err > 0.0 ? (err - 1.5) : (err + 1.5);
            e->lvl_gain_db += clampd(0.03 * eff, -0.0064, 0.0064);
            e->lvl_gain_db = clampd(e->lvl_gain_db, -6.0, 12.0);
        }
    }
    e->lvl_acc = 0.0;
    e->lvl_n = 0;
    e->m_blocks++;
}

#if !defined(N3K0_ENGINE_AS_LIB) && !defined(N3K0_ENGINE_NO_MAIN)
static void engine_meter(Engine *e, FILE *fp) {
    if (e->m_blocks < 8) return;
    double n = (double)e->m_blocks * BLOCK_SIZE;
    double pitch_prog = e->pt.ready ? 1.0 : (double)e->pt.init_n / PT_INIT_N;
    double timbre_prog = e->tt.ready ? e->tt.conf : 0.0;
    double prof_conf = 0.0;
    if (e->pt.ready && e->tt.ready) prof_conf = fmin(clampd(e->pt.n_eff / 200.0, 0.0, 1.0), e->tt.conf);
    else if (e->pt.ready) prof_conf = clampd(e->pt.n_eff / 200.0, 0.0, 1.0);
    else if (e->tt.ready) prof_conf = e->tt.conf;
    double np_lat_ms = (e->np.mix > 0.01 && __atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE))
                           ? (1000.0 * __atomic_load_n(&e->np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                           : 0.0;
    pthread_mutex_lock(&g_lock);
    int np_en = g_p.neural_polish;
    double dn_s = g_p.denoise;
    int dn_mode = g_p.denoise_mode;
    int spec_en = g_p.spec_enable;
    int rvc_en = g_p.rvc_enable;
    pthread_mutex_unlock(&g_lock);
    double dn_lat_ms = 0.0;
    double dn_att_db = 0.0;
    if (dn_s > 0.001) {
        if (dn_mode == 1 && __atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE)) {
            dn_lat_ms = 1000.0 * GT_LAT / SAMPLE_RATE;
            dn_att_db = e->gtcrn.last_att_db;
        } else {
            dn_lat_ms = 1000.0 * DN_HOP / SAMPLE_RATE;
            dn_att_db = e->dn.last_att_db;
        }
    }
    int rvc_ready = __atomic_load_n(&e->rvc.ready, __ATOMIC_ACQUIRE);
    int rvc_loading = __atomic_load_n(&e->rvc.loading, __ATOMIC_ACQUIRE);
    int rvc_failed = __atomic_load_n(&e->rvc.failed, __ATOMIC_ACQUIRE);
    int rvc_st = 0;
    if (rvc_loading) rvc_st = 3;
    else if (rvc_ready && rvc_en && e->rvc.mix > 0.5) rvc_st = 1;
    else if (rvc_ready) rvc_st = 2;
    else if (rvc_failed) rvc_st = -1;
    double rvc_ms = 0.1 * (double)__atomic_load_n(&e->rvc.last_ms_x10, __ATOMIC_ACQUIRE);
    int rvc_ep = __atomic_load_n(&e->rvc.ep_active_pub, __ATOMIC_ACQUIRE);
    int rvc_sr = __atomic_load_n(&e->rvc.sr_pub, __ATOMIC_ACQUIRE);
    double io_samples = (e->io_lat_samples > 0.0) ? e->io_lat_samples
                                                  : (
#ifdef _WIN32
                                                        3.0
#else
                                                        (e->low_latency ? 1.5 : 2.0)
#endif
                                                        * (double)BLOCK_SIZE);
    double total_lat_ms = (rvc_st == 1 && e->rvc.latency_samples > 0)
                              ? (1000.0 * ((double)e->rvc.latency_samples + io_samples) / SAMPLE_RATE +
                                 e->extra_lat_ms + dn_lat_ms)
                              : (1000.0 * ((double)e->latency + io_samples) / SAMPLE_RATE +
                                 e->extra_lat_ms + np_lat_ms + dn_lat_ms);
    fprintf(fp,
            "METER in=%.1f inpk=%.1f out=%.1f peak=%.1f gate=%.2f f0=%.1f f0est=%.1f st=%.2f pready=%d pprog=%.2f "
            "formant=%.3f timbre=%.0f tprog=%.2f gthr=%.1f noise=%.1f lvl=%.1f ct=%.2f h1=%.1f lat=%.0f bk=%d "
            "vbins=%d sw=%d h12=%.1f conf=%.2f rep=%d np=%d f1=%.0f f2=%.0f dn=%.2f dnm=%d dng=%.1f gr=%.1f "
            "rvc=%d rvc_ms=%.1f rvc_ep=%d rvc_sr=%d xrun=%u\n",
            10.0 * log10(e->m_in_sq / n + 1e-12), 20.0 * log10(e->m_in_peak + 1e-9),
            10.0 * log10(e->m_out_sq / n + 1e-12),
            20.0 * log10(e->m_peak + 1e-9), e->gate_gain, (double)e->ps.last_f0,
            e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0, e->cur_st, e->pt.ready, pitch_prog, e->formant_cur,
            e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0, timbre_prog, e->gate_thr_db, e->noise_db,
            e->lvl_gain_db, e->contour_st, e->backend == BK_CEP ? e->cep.h1_boost_db : e->sf.h1_boost_db,
            total_lat_ms, e->backend, e->tt.n_vbins, e->spk_sw_count,
            e->backend == BK_CEP ? e->cep.h12_ema : e->sf.h12_ema, prof_conf, e->relearn_epoch,
            (__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && e->np.mix > 0.5)
                ? 1
                : (__atomic_load_n(&e->np.init_tried, __ATOMIC_ACQUIRE) &&
                   !__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && np_en)
                      ? -1
                      : 0,
            e->tt.last_f1, e->tt.last_f2, dn_s, dn_mode, dn_att_db, e->comp_gr_db,
            rvc_st, rvc_ms, rvc_ep, rvc_sr, e->io_xruns);
    if (spec_en) {
        fprintf(fp, "SPEC pre=");
        for (int b = 0; b < N3K0_SPEC_BANDS; b++)
            fprintf(fp, "%d%c", (int)llround((double)e->spec.pre_db[b]), (b + 1 == N3K0_SPEC_BANDS) ? ' ' : ',');
        fprintf(fp, "post=");
        for (int b = 0; b < N3K0_SPEC_BANDS; b++)
            fprintf(fp, "%d%c", (int)llround((double)e->spec.post_db[b]), (b + 1 == N3K0_SPEC_BANDS) ? '\n' : ',');
    }
    fflush(fp);
    e->m_in_sq = e->m_in_peak = e->m_out_sq = e->m_peak = 0.0;
    e->m_blocks = 0;
}

/* ------------------------------------------------------------------ */
/* Offline mode (testing)                                              */
/* ------------------------------------------------------------------ */
static struct {
    double t;
    const char *kv;
    int done;
} g_at[32];
static int g_n_at;

static int run_offline(const char *inp, const char *outp, int low_latency, double f0_init, double timbre_init,
                       double h12_init, double conf_init) {
    g_offline = 1;
    FILE *fi = fopen_utf8(inp, "rb"), *fo = fopen_utf8(outp, "wb");
    if (!fi || !fo) {
        fprintf(stderr, "ERROR cannot open offline files\n");
        if (fi) fclose(fi);
        if (fo) fclose(fo);
        return 1;
    }
    static Engine e;
    if (engine_init(&e, low_latency, f0_init, timbre_init, h12_init, conf_init) != 0) {
        fclose(fi);
        fclose(fo);
        return 1;
    }
    unsigned dn_lat = 0;
    if (g_p.denoise > 0.001) {
        dn_lat = (g_p.denoise_mode == 1 && e.gtcrn.available) ? GT_LAT : DN_HOP;
    }
    int rvc_off_on = (g_p.rvc_enable && __atomic_load_n(&e.rvc.ready, __ATOMIC_ACQUIRE));
    unsigned base_lat = rvc_off_on ? (unsigned)e.rvc.latency_samples : e.latency;
    unsigned np_lat = (!rvc_off_on && __atomic_load_n(&e.np.available, __ATOMIC_ACQUIRE) && g_p.neural_polish)
                          ? (unsigned)__atomic_load_n(&e.np.active_lat, __ATOMIC_ACQUIRE)
                          : 0;
    fprintf(stderr, "READY latency_ms=%.1f latency_samples=%u mode=%s\n",
            1000.0 * (base_lat + dn_lat + np_lat) / SAMPLE_RATE, base_lat + dn_lat + np_lat,
            low_latency ? "short" : "standard");
    fflush(stderr);
    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    size_t n;
    long blocks = 0;
    while ((n = fread(in, sizeof(float), BLOCK_SIZE, fi)) > 0) {
        for (size_t i = n; i < BLOCK_SIZE; i++) in[i] = 0.0f;
        for (int k = 0; k < g_n_at; k++) /* scheduled parameter changes (tests) */
            if (!g_at[k].done && (double)blocks * BLOCK_SIZE / SAMPLE_RATE >= g_at[k].t) {
                if (apply_kv(g_at[k].kv) != 0)
                    fprintf(stderr, "WARN ignored invalid --set-at '%s'\n", g_at[k].kv);
                g_at[k].done = 1;
            }
        engine_process(&e, in, out);
        fwrite(out, sizeof(float), BLOCK_SIZE, fo);
        if (++blocks % 94 == 0) engine_meter(&e, stdout);
    }
    int rvc_fin = e.rvc_active_last && e.rvc.mix > 0.5;
    unsigned np_fin_lat = (!rvc_fin && __atomic_load_n(&e.np.available, __ATOMIC_ACQUIRE) && e.np.mix > 0.5)
                              ? (unsigned)__atomic_load_n(&e.np.active_lat, __ATOMIC_ACQUIRE)
                              : 0;
    fprintf(stderr,
            "DONE underflows_dry=%u f0_est=%.1f shift_st=%.2f timbre=%.0f "
            "formant=%.3f noise=%.1f gthr=%.1f lvl=%.1f sf_voiced=%.3f sf_fric=%.3f h12=%.1f h1boost=%.1f "
            "ps_underflows=%u ps_voiced=%.3f backend=%s ps_lat=%d final_latency=%u vbins=%d sw=%d "
            "rvc_ms=%.1f rvc_sr=%d\n",
            e.dry.underflows, e.pt.ready ? pow(2.0, e.pt.est_log2) : 0.0,
            e.cur_st, e.tt.ready ? pow(2.0, e.tt.est_log2) : 0.0, e.formant_cur, e.noise_db, e.gate_thr_db,
            e.lvl_gain_db,
            e.backend == BK_CEP ? (double)e.cep.voiced_frames / (e.cep.frames + 1)
                                : (double)e.sf.voiced_frames / (e.sf.frames + 1),
            e.backend == BK_CEP ? (double)e.cep.fric_frames / (e.cep.frames + 1)
                                : (double)e.sf.fric_frames / (e.sf.frames + 1),
            e.backend == BK_CEP ? e.cep.h12_ema : e.sf.h12_ema,
            e.backend == BK_CEP ? e.cep.h1_boost_db : e.sf.h1_boost_db,
            e.ps.underflows, (double)e.ps.voiced_frames / (e.ps.frames + 1),
            rvc_fin ? "rvc" : (e.backend == BK_PSOLA ? "psola" : "cepstral"), e.ps.lat,
            (rvc_fin ? (unsigned)e.rvc.latency_samples : e.latency) +
        (e.gtcrn.active ? GT_LAT : (e.dn.active ? DN_HOP : 0)) + np_fin_lat,
            e.tt.n_vbins, e.spk_sw_count,
            0.1 * (double)__atomic_load_n(&e.rvc.last_ms_x10, __ATOMIC_ACQUIRE),
            __atomic_load_n(&e.rvc.sr_pub, __ATOMIC_ACQUIRE));
    fclose(fi);
    fclose(fo);
    if (g_f0dump) {
        fclose(g_f0dump);
        g_f0dump = NULL;
    }
    engine_free(&e);
    return 0;
}

/* ------------------------------------------------------------------ */
/* Live mode                                                           */
/* ------------------------------------------------------------------ */
int main(int argc, char **argv) {
#ifdef _WIN32
    win_utf8_argv(&argc, &argv);
#endif
    const char *in_dev = NULL, *out_dev = NULL, *mon_dev = NULL, *off_in = NULL, *off_out = NULL;
    int low_latency = 0, list_devs = 0, echo_cancel = 0;
    double f0_init = 0.0, timbre_init = 0.0, h12_init = NAN, conf_init = NAN;

    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--in") && i + 1 < argc) in_dev = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out_dev = argv[++i];
        else if (!strcmp(argv[i], "--mon") && i + 1 < argc) mon_dev = argv[++i];
        else if (!strcmp(argv[i], "--low-latency") && i + 1 < argc) low_latency = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--echo-cancel") && i + 1 < argc) echo_cancel = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--list-devices")) list_devs = 1;
        else if (!strcmp(argv[i], "--np-pipe")) g_np_force_pipe = 1;
        else if (!strcmp(argv[i], "--f0-init") && i + 1 < argc) f0_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--timbre-init") && i + 1 < argc) timbre_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--h12-init") && i + 1 < argc) h12_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--conf-init") && i + 1 < argc) conf_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--rvc-voice") && i + 1 < argc) {
            snprintf(g_rvc_voice, sizeof(g_rvc_voice), "%s", argv[++i]);
            g_rvc_cmd = 1;
        } else if (!strcmp(argv[i], "--rvc-voice2") && i + 1 < argc) {
            snprintf(g_rvc_voice2, sizeof(g_rvc_voice2), "%s", argv[++i]);
        } else if (!strcmp(argv[i], "--rvc-vec") && i + 1 < argc) {
            snprintf(g_rvc_vec, sizeof(g_rvc_vec), "%s", argv[++i]);
        } else if (!strcmp(argv[i], "--rvc-fcpe") && i + 1 < argc) {
            snprintf(g_rvc_fcpe, sizeof(g_rvc_fcpe), "%s", argv[++i]);
        } else if (!strcmp(argv[i], "--rvc-index") && i + 1 < argc) {
            snprintf(g_rvc_index, sizeof(g_rvc_index), "%s", argv[++i]);
        } else if (!strcmp(argv[i], "--set") && i + 1 < argc) {
            if (apply_kv(argv[++i]) != 0) fprintf(stderr, "WARN bad --set '%s'\n", argv[i]);
        } else if (!strcmp(argv[i], "--offline") && i + 2 < argc) {
            off_in = argv[++i];
            off_out = argv[++i];
        } else if (!strcmp(argv[i], "--dump-f0") && i + 1 < argc) {
            const char *fp_path = argv[++i];
            if (g_f0dump) fclose(g_f0dump);
            g_f0dump = fopen_utf8(fp_path, "w");
            if (!g_f0dump) {
                fprintf(stderr, "WARN cannot open --dump-f0 '%s'\n", fp_path);
                fflush(stderr);
            }
        } else if (!strcmp(argv[i], "--set-at") && i + 1 < argc) { /* SECONDS:key=value */
            const char *a = argv[++i], *c = strchr(a, ':');
            char *end = NULL;
            double ts = c ? strtod(a, &end) : -1.0;
            if (!c || end == a || end != c || !isfinite(ts) || ts < 0.0) {
                fprintf(stderr, "WARN ignored invalid --set-at '%s'\n", a);
                fflush(stderr);
            } else if (g_n_at >= 32) {
                fprintf(stderr, "WARN ignoring extra --set-at '%s' (max 32)\n", a);
                fflush(stderr);
            } else {
                g_at[g_n_at].t = ts;
                g_at[g_n_at].kv = c + 1;
                g_n_at++;
            }
        }
    }
    if (off_in) return run_offline(off_in, off_out, low_latency, f0_init, timbre_init, h12_init, conf_init);
    if (g_n_at > 0) {
        fprintf(stderr, "WARN --set-at is only supported in --offline mode (ignoring %d scheduled change%s)\n",
                g_n_at, g_n_at == 1 ? "" : "s");
        fflush(stderr);
    }
#ifdef _WIN32
    if (list_devs) return win_list_devices();
#else
    (void)list_devs;
#endif
    if (!in_dev || !out_dev) {
        fprintf(stderr, "Usage: %s --in <source> --out <sink> [--mon <sink>] [--low-latency 0|1] "
                        "[--echo-cancel 0|1] [--f0-init Hz] [--timbre-init Hz] [--h12-init dB] [--conf-init 0..1] "
                        "[--set key=value ...]\n",
                argv[0]);
        return 1;
    }
    if (mon_dev && mon_dev[0] && !strcmp(mon_dev, out_dev)) {
        fprintf(stderr, "WARN ignoring --mon '%s' because it matches --out (would double audio)\n", mon_dev);
        fflush(stderr);
        mon_dev = NULL;
    }

#ifdef _WIN32
    signal(SIGINT, handle_sig);
    signal(SIGTERM, handle_sig);
    WinMmcss mmcss;
    win_mmcss_begin(&mmcss);

    ma_context ctx;
    ma_backend backends[] = {ma_backend_wasapi};
    if (ma_context_init(backends, 1, NULL, &ctx) != MA_SUCCESS) {
        fprintf(stderr, "ERROR cannot initialize WASAPI context\n");
        win_mmcss_end(&mmcss);
        return 1;
    }
    ma_device_info *play = NULL, *cap = NULL;
    ma_uint32 nplay = 0, ncap = 0;
    if (ma_context_get_devices(&ctx, &play, &nplay, &cap, &ncap) != MA_SUCCESS) {
        fprintf(stderr, "ERROR cannot enumerate WASAPI devices\n");
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 1;
    }
    const ma_device_id *in_id = win_find_device(cap, ncap, in_dev);
    if (!in_id) {
        fprintf(stderr, "ERROR microphone not found: %s\n", in_dev);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 2;
    }
    const ma_device_id *out_id = win_find_device(play, nplay, out_dev);
    if (!out_id) {
        fprintf(stderr, "ERROR virtual output not found: %s (install VB-Cable)\n", out_dev);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 3;
    }
    const ma_device_id *mon_id = (mon_dev && mon_dev[0]) ? win_find_device(play, nplay, mon_dev) : NULL;
    if (mon_dev && mon_dev[0] && !mon_id) {
        fprintf(stderr, "WARN monitor device not found: %s\n", mon_dev);
        fflush(stderr);
    }

    static Engine e;
    if (engine_init(&e, low_latency, f0_init, timbre_init, h12_init, conf_init) != 0) {
        fprintf(stderr, "ERROR cannot initialise DSP engine\n");
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 4;
    }

    ma_device dev_in, dev_out, dev_mon, dev_loop;
    int has_mon = 0, has_loop = 0;
#ifdef N3K0_HAVE_AEC
    AecState *aec = NULL;
#endif

    ma_device_config c_in = ma_device_config_init(ma_device_type_capture);
    c_in.capture.pDeviceID = in_id;
    c_in.capture.format = ma_format_f32;
    c_in.capture.channels = 1;
    c_in.sampleRate = SAMPLE_RATE;
    c_in.periodSizeInFrames = BLOCK_SIZE;
    c_in.dataCallback = win_cap_cb;
    if (ma_device_init(&ctx, &c_in, &dev_in) != MA_SUCCESS) {
        fprintf(stderr, "ERROR cannot open microphone '%s'\n", in_dev);
        engine_free(&e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 2;
    }

    ma_device_config c_out = ma_device_config_init(ma_device_type_playback);
    c_out.playback.pDeviceID = out_id;
    c_out.playback.format = ma_format_f32;
    c_out.playback.channels = 2;
    c_out.sampleRate = SAMPLE_RATE;
    c_out.periodSizeInFrames = BLOCK_SIZE;
    c_out.dataCallback = win_out_cb;
    if (ma_device_init(&ctx, &c_out, &dev_out) != MA_SUCCESS) {
        fprintf(stderr, "ERROR cannot open virtual output '%s'\n", out_dev);
        ma_device_uninit(&dev_in);
        engine_free(&e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 3;
    }

    if (mon_id) {
        ma_device_config c_mon = ma_device_config_init(ma_device_type_playback);
        c_mon.playback.pDeviceID = mon_id;
        c_mon.playback.format = ma_format_f32;
        c_mon.playback.channels = 2;
        c_mon.sampleRate = SAMPLE_RATE;
        c_mon.periodSizeInFrames = BLOCK_SIZE;
        c_mon.dataCallback = win_mon_cb;
        if (ma_device_init(&ctx, &c_mon, &dev_mon) == MA_SUCCESS) has_mon = 1;
        else fprintf(stderr, "WARN monitor device unavailable: %s\n", mon_dev);
    }

    if (echo_cancel) {
#ifdef N3K0_HAVE_AEC
        aec = aec_new(SAMPLE_RATE);
        if (aec) {
            ma_device_config c_loop = ma_device_config_init(ma_device_type_loopback);
            c_loop.capture.pDeviceID = NULL; /* always capture default Windows playback device */
            c_loop.capture.format = ma_format_f32;
            c_loop.capture.channels = 1;
            c_loop.sampleRate = SAMPLE_RATE;
            c_loop.periodSizeInFrames = BLOCK_SIZE;
            c_loop.dataCallback = win_loop_cb;
            if (ma_device_init(&ctx, &c_loop, &dev_loop) == MA_SUCCESS) {
                has_loop = 1;
            } else {
                fprintf(stderr, "WARN echo cancellation loopback unavailable\n");
                aec_free(aec);
                aec = NULL;
            }
        } else {
            fprintf(stderr, "WARN echo cancellation init failed\n");
        }
#else
        fprintf(stderr, "WARN echo cancellation was not compiled into this build\n");
#endif
    }

    g_in_wake_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    rt_ring_init(&g_in_ring, 512.0);
    rt_ring_init(&g_out_ring, (double)(BLOCK_SIZE * 3));
    rt_ring_init(&g_mon_ring, (double)(BLOCK_SIZE * 3));
#ifdef N3K0_HAVE_AEC
    rt_ring_init(&g_aec_ref, 512.0);
#endif
    /* Prefill 3 blocks (768 samples) so WASAPI 480-frame shared-mode callbacks vs 256-sample
     * blocks never hit a startup underrun or 0-margin 80 ms beat edge. */
    rt_ring_push_zeros(&g_out_ring, BLOCK_SIZE * 3, 6144u);
    rt_ring_push_zeros(&g_mon_ring, BLOCK_SIZE * 3, 6144u);
    if (ma_device_start(&dev_in) != MA_SUCCESS || ma_device_start(&dev_out) != MA_SUCCESS) {
        fprintf(stderr, "ERROR failed to start audio streams\n");
        if (has_loop) ma_device_uninit(&dev_loop);
#ifdef N3K0_HAVE_AEC
        if (aec) aec_free(aec);
#endif
        if (has_mon) ma_device_uninit(&dev_mon);
        ma_device_uninit(&dev_out);
        ma_device_uninit(&dev_in);
        if (g_in_wake_ev) { CloseHandle(g_in_wake_ev); g_in_wake_ev = NULL; }
        engine_free(&e);
        ma_context_uninit(&ctx);
        win_mmcss_end(&mmcss);
        return 5;
    }
    if (has_mon && ma_device_start(&dev_mon) != MA_SUCCESS) {
        fprintf(stderr, "WARN monitor device failed to start: %s\n", mon_dev);
        ma_device_uninit(&dev_mon);
        has_mon = 0;
    }
    if (has_loop && ma_device_start(&dev_loop) != MA_SUCCESS) {
        fprintf(stderr, "WARN echo cancellation loopback failed to start\n");
        ma_device_uninit(&dev_loop);
        has_loop = 0;
#ifdef N3K0_HAVE_AEC
        if (aec) {
            aec_free(aec);
            aec = NULL;
        }
#endif
    }

    e.extra_lat_ms = has_loop ? 10.0 : 0.0;
    pthread_mutex_lock(&g_lock);
    int np_init_en = g_p.neural_polish;
    double dn_init = g_p.denoise;
    int dnm_init = g_p.denoise_mode;
    pthread_mutex_unlock(&g_lock);
    double np_ready_ms = (__atomic_load_n(&e.np.available, __ATOMIC_ACQUIRE) && np_init_en)
                             ? (1000.0 * __atomic_load_n(&e.np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                             : 0.0;
    double dn_ready_ms =
        (dn_init > 0.001)
            ? (1000.0 *
               ((dnm_init == 1 && __atomic_load_n(&e.gtcrn.available, __ATOMIC_ACQUIRE)) ? GT_LAT : DN_HOP) /
               SAMPLE_RATE)
            : 0.0;
    double lat_ms = 1000.0 * (e.latency + 3 * BLOCK_SIZE) / SAMPLE_RATE + e.extra_lat_ms + np_ready_ms + dn_ready_ms;
    fprintf(stderr, "READY latency_ms=%.0f mode=%s aec=%d\n", lat_ms, low_latency ? "short" : "standard", has_loop);
    fflush(stderr);

    pthread_t th_in;
    int th_in_ok = (pthread_create(&th_in, NULL, stdin_thread, NULL) == 0);

    float in[BLOCK_SIZE], out[BLOCK_SIZE], ref[BLOCK_SIZE];
    double win_io_ema = (double)(BLOCK_SIZE * 3);
    int prev_mon_on = 0;
#ifdef N3K0_HAVE_AEC
    int aec_idle_blocks = 0;
#endif
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
        if (rt_ring_count(&g_in_ring) < BLOCK_SIZE) {
            HANDLE ev_w = __atomic_load_n(&g_in_wake_ev, __ATOMIC_ACQUIRE);
            if (ev_w) WaitForSingleObject(ev_w, 50);
            else Sleep(2);
        }
        if (!__atomic_load_n(&g_running, __ATOMIC_ACQUIRE) || rt_ring_count(&g_in_ring) < BLOCK_SIZE) continue;
        if (rt_ring_pop_cap(&g_in_ring, in, BLOCK_SIZE, 512u, 1280u, (!e.det_open && e.byp < 0.01)) < BLOCK_SIZE) continue;

#ifdef N3K0_HAVE_AEC
        if (aec && has_loop) {
            int est_ms = (int)((rt_ring_count(&g_in_ring) + rt_ring_count(&g_aec_ref)) * 1000 / SAMPLE_RATE) + 16;
            aec_set_delay_ms(aec, est_ms);
            if (rt_ring_count(&g_aec_ref) >= BLOCK_SIZE) {
                unsigned rn = rt_ring_pop_raw(&g_aec_ref, ref, BLOCK_SIZE, 2048u, 512u);
                if (rn > 0u) aec_render(aec, ref, (int)rn);
                aec_idle_blocks = 0;
            } else if (++aec_idle_blocks >= 6) {
                /* WASAPI loopback emits no packets while system audio is silent: flush tail then tick render clock */
                unsigned rn = rt_ring_pop_raw(&g_aec_ref, ref, BLOCK_SIZE, 2048u, 512u);
                if (rn < BLOCK_SIZE) memset(ref + rn, 0, sizeof(float) * (BLOCK_SIZE - rn));
                aec_render(aec, ref, BLOCK_SIZE);
            }
            aec_process(aec, in, BLOCK_SIZE);
        }
#else
        (void)ref;
#endif
        engine_process(&e, in, out);
        rt_ring_push(&g_out_ring, out, BLOCK_SIZE, 6144u);
        int mon_on;
        float mon_gain;
        pthread_mutex_lock(&g_lock);
        mon_on = g_p.mon_enable;
        mon_gain = (float)pow(10.0, g_p.mon_gain_db / 20.0);
        pthread_mutex_unlock(&g_lock);
        win_store_f32(&g_win_mon_gain_bits, mon_gain);
        if (mon_on && has_mon) {
            if (!prev_mon_on) {
                unsigned cur_mon = rt_ring_count(&g_mon_ring);
                if (cur_mon < (unsigned)(BLOCK_SIZE * 3))
                    rt_ring_push_zeros(&g_mon_ring, (unsigned)(BLOCK_SIZE * 3) - cur_mon, 6144u);
            }
            __atomic_store_n(&g_win_mon_enabled, 1, __ATOMIC_RELEASE);
            rt_ring_push(&g_mon_ring, out, BLOCK_SIZE, 6144u);
        } else {
            __atomic_store_n(&g_win_mon_enabled, 0, __ATOMIC_RELEASE);
        }
        prev_mon_on = (mon_on && has_mon);
        double cur_fill = (double)(rt_ring_count(&g_in_ring) + rt_ring_count(&g_out_ring));
        win_io_ema += 0.04 * (cur_fill - win_io_ema);
        e.io_lat_samples = win_io_ema;
        e.io_xruns = __atomic_load_n(&g_in_ring.recoveries, __ATOMIC_RELAXED) +
                     __atomic_load_n(&g_in_ring.producer_drops, __ATOMIC_RELAXED) +
                     __atomic_load_n(&g_out_ring.recoveries, __ATOMIC_RELAXED) +
                     __atomic_load_n(&g_out_ring.producer_drops, __ATOMIC_RELAXED) +
                     __atomic_load_n(&g_out_ring.underruns, __ATOMIC_RELAXED);
        wav_write_pair(out, e.dry_aligned, BLOCK_SIZE);
        engine_meter(&e, stdout);
    }

    __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
    wake_all();
    if (th_in_ok) pthread_join(th_in, NULL);
    wav_shutdown_threads();
    if (has_loop) ma_device_uninit(&dev_loop);
#ifdef N3K0_HAVE_AEC
    if (aec) aec_free(aec);
#endif
    if (has_mon) ma_device_uninit(&dev_mon);
    ma_device_uninit(&dev_out);
    ma_device_uninit(&dev_in);
    if (g_in_wake_ev) { CloseHandle(g_in_wake_ev); g_in_wake_ev = NULL; }
    engine_free(&e);
    if (g_f0dump) { fclose(g_f0dump); g_f0dump = NULL; }
    ma_context_uninit(&ctx);
    win_mmcss_end(&mmcss);
    return 0;
#else
#ifdef __linux__
    prctl(PR_SET_PDEATHSIG, SIGTERM); /* never outlive the GUI */
#endif
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = handle_sig;
    sigaction(SIGINT, &sa, NULL);
    sigaction(SIGTERM, &sa, NULL);
    signal(SIGPIPE, SIG_IGN);

    if (!strcmp(in_dev, "N3K0_VoiceChanger_Mic") || !strcmp(in_dev, "N3K0_VoiceChanger_Sink") ||
        !strcmp(in_dev, "N3K0_VoiceChanger_Sink.monitor") || !strcmp(in_dev, out_dev)) {
        fprintf(stderr, "ERROR refusing to capture own virtual device '%s' (would cause feedback loop)\n", in_dev);
        return 2;
    }
    {
        char out_mon[300];
        snprintf(out_mon, sizeof(out_mon), "%.255s.monitor", out_dev);
        if (!strcmp(in_dev, out_mon)) {
            fprintf(stderr, "ERROR refusing to capture own virtual device '%s' (would cause feedback loop)\n", in_dev);
            return 2;
        }
        char vp[64];
        la_sanitize_virtual_prefix(vp, sizeof(vp));
        if (vp[0]) {
            char v_mic[128], v_sink[128], v_mon[140];
            snprintf(v_mic, sizeof(v_mic), "%s_Mic", vp);
            snprintf(v_sink, sizeof(v_sink), "%s_Sink", vp);
            snprintf(v_mon, sizeof(v_mon), "%s_Sink.monitor", vp);
            if (!strcmp(in_dev, v_mic) || !strcmp(in_dev, v_sink) || !strcmp(in_dev, v_mon)) {
                fprintf(stderr, "ERROR refusing to capture own virtual device '%s' (would cause feedback loop)\n", in_dev);
                return 2;
            }
            if (mon_dev && (!strcmp(mon_dev, v_sink) || !strcmp(mon_dev, "N3K0_VoiceChanger_Sink"))) {
                fprintf(stderr, "WARN ignoring --mon '%s' because it targets a virtual sink (would double audio)\n", mon_dev);
                fflush(stderr);
                mon_dev = NULL;
            }
        } else if (mon_dev && !strcmp(mon_dev, "N3K0_VoiceChanger_Sink")) {
            fprintf(stderr, "WARN ignoring --mon '%s' because it targets a virtual sink (would double audio)\n", mon_dev);
            fflush(stderr);
            mon_dev = NULL;
        }
    }
    /* Pin PipeWire-Pulse fallback streams so WirePlumber never reroutes or falls back Mic Capture onto the virtual mic */
    const char *prev_pp = getenv("PULSE_PROP");
    if (prev_pp && prev_pp[0]) {
        int need_rec = !strstr(prev_pp, "node.dont-reconnect");
        int need_fb = !strstr(prev_pp, "node.dont-fallback");
        if (need_rec || need_fb) {
            size_t cap = strlen(prev_pp) + 64;
            char *merged = (char *)malloc(cap);
            if (merged) {
                snprintf(merged, cap, "%s%s%s", prev_pp,
                         need_rec ? " node.dont-reconnect=true" : "",
                         need_fb ? " node.dont-fallback=true" : "");
                setenv("PULSE_PROP", merged, 1);
                free(merged);
            }
        }
    } else {
        setenv("PULSE_PROP", "node.dont-reconnect=true node.dont-fallback=true", 1);
    }
    if (!getenv("PIPEWIRE_LATENCY")) setenv("PIPEWIRE_LATENCY", low_latency ? "128/48000" : "256/48000", 0);

    /* Initialise DSP engine (and any startup neural models/worker threads) BEFORE opening live RT audio streams,
     * matching Windows startup order so startup model loads never cause audio ring underruns or inherit nice -15. */
    static Engine e;
    if (engine_init(&e, low_latency, f0_init, timbre_init, h12_init, conf_init) != 0) {
        fprintf(stderr, "ERROR cannot initialise DSP engine\n");
        return 4;
    }

    static LinuxAudio la;
    int la_rc = linux_audio_open(&la, in_dev, out_dev, mon_dev, low_latency, echo_cancel);
    if (la_rc != 0) {
        engine_free(&e);
        return la_rc;
    }
    __atomic_store_n(&g_la_active, &la, __ATOMIC_RELEASE);
    if (echo_cancel) e.extra_lat_ms = 10.0;
    e.io_lat_samples = linux_audio_io_lat_samples(&la);

    pthread_mutex_lock(&g_lock);
    int np_init_en = g_p.neural_polish;
    double dn_init = g_p.denoise;
    int dn_mode_init = g_p.denoise_mode;
    pthread_mutex_unlock(&g_lock);
    double np_ready_ms = (__atomic_load_n(&e.np.available, __ATOMIC_ACQUIRE) && np_init_en)
                             ? (1000.0 * __atomic_load_n(&e.np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                             : 0.0;
    double dn_ready_ms = 0.0;
    if (dn_init > 0.001) {
        dn_ready_ms = (dn_mode_init == 1 && __atomic_load_n(&e.gtcrn.available, __ATOMIC_ACQUIRE))
                          ? (1000.0 * GT_LAT / SAMPLE_RATE)
                          : (1000.0 * DN_HOP / SAMPLE_RATE);
    }
    double lat_ms = 1000.0 * ((double)e.latency + e.io_lat_samples) / SAMPLE_RATE + e.extra_lat_ms + np_ready_ms + dn_ready_ms;
    fprintf(stderr, "READY latency_ms=%.0f mode=%s backend=%s\n", lat_ms, low_latency ? "short" : "standard",
            la.backend == LA_PIPEWIRE ? "pipewire" : "pulse-async");
    fflush(stderr);

    pthread_t th_in;
    int th_in_ok = (pthread_create(&th_in, NULL, stdin_thread, NULL) == 0);

    /* Elevate ONLY the DSP thread via RTKit (nice -15) after spawning background helper threads */
    n3k0_linux_boost_dsp_thread();

    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    int rc = 0;
    while (__atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
        int wrc = linux_audio_wait_block(&la, in, (!e.det_open && e.byp < 0.01), &g_running);
        if (wrc != 0) {
            if (wrc < 0 && __atomic_load_n(&g_running, __ATOMIC_ACQUIRE)) {
                fprintf(stderr, "ERROR %s\n",
                        wrc == -5 ? "microphone disconnected or read failed"
                                  : "virtual output disconnected or write failed");
                rc = -wrc;
            }
            break;
        }
        engine_process(&e, in, out);
        int mon_on;
        float mon_gain;
        pthread_mutex_lock(&g_lock);
        mon_on = g_p.mon_enable;
        mon_gain = (float)pow(10.0, g_p.mon_gain_db / 20.0);
        pthread_mutex_unlock(&g_lock);
        linux_audio_push_out(&la, out, mon_on, mon_gain);
        e.io_lat_samples = linux_audio_io_lat_samples(&la);
        e.io_xruns = linux_audio_xruns(&la);
        wav_write_pair(out, e.dry_aligned, BLOCK_SIZE);
        engine_meter(&e, stdout);
    }

    __atomic_store_n(&g_running, 0, __ATOMIC_RELEASE);
    wake_all();
    if (th_in_ok) pthread_join(th_in, NULL);
    wav_shutdown_threads();
    engine_free(&e);
    if (g_f0dump) { fclose(g_f0dump); g_f0dump = NULL; }
    __atomic_store_n(&g_la_active, NULL, __ATOMIC_RELEASE);
    linux_audio_close(&la);
    return rc;
#endif
}
#endif /* !N3K0_ENGINE_AS_LIB && !N3K0_ENGINE_NO_MAIN */
