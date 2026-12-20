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
#include <sys/prctl.h>
#include <unistd.h>
#else
#include <ctype.h>
#include <windows.h>
#include <shellapi.h>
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

#ifdef _WIN32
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

#include "neural_polish.h"

#define SAMPLE_RATE 48000
#define BLOCK_SIZE 256
#define FIFO_CAP 32768 /* power of two */
#define FIFO_MASK (FIFO_CAP - 1)
#define MON_RING_CAP 16384
#define SF_VTHR 0.07         /* source-filter stage: cepstral peak (nepers) for "voiced" */
#define GATE_LOOKAHEAD 480   /* 10 ms */

#ifndef _WIN32
/* ------------------------------------------------------------------ */
/* Minimal ABI for libpulse-simple.so.0 (no -devel headers required)   */
/* ------------------------------------------------------------------ */
typedef enum { PA_STREAM_PLAYBACK = 1, PA_STREAM_RECORD = 2 } pa_stream_direction_t;
typedef enum { PA_SAMPLE_FLOAT32LE = 5 } pa_sample_format_t;
typedef struct {
    pa_sample_format_t format;
    uint32_t rate;
    uint8_t channels;
} pa_sample_spec;
typedef struct {
    uint32_t maxlength, tlength, prebuf, minreq, fragsize;
} pa_buffer_attr;
typedef struct pa_simple pa_simple;
typedef pa_simple *(*fn_pa_simple_new)(const char *, const char *, pa_stream_direction_t, const char *,
                                       const char *, const pa_sample_spec *, const void *,
                                       const pa_buffer_attr *, int *);
typedef int (*fn_pa_simple_read)(pa_simple *, void *, size_t, int *);
typedef int (*fn_pa_simple_write)(pa_simple *, const void *, size_t, int *);
typedef void (*fn_pa_simple_free)(pa_simple *);
typedef const char *(*fn_pa_strerror)(int);

static fn_pa_simple_new p_pa_simple_new;
static fn_pa_simple_read p_pa_simple_read;
static fn_pa_simple_write p_pa_simple_write;
static fn_pa_simple_free p_pa_simple_free;
static fn_pa_strerror p_pa_strerror;

static const char *pa_err(int e) { return p_pa_strerror ? p_pa_strerror(e) : "error"; }

static int load_pulse_simple(void) {
    void *h = dlopen("libpulse-simple.so.0", RTLD_NOW);
    if (!h) {
        fprintf(stderr, "ERROR dlopen libpulse-simple.so.0 failed: %s\n", dlerror());
        return -1;
    }
    p_pa_simple_new = (fn_pa_simple_new)dlsym(h, "pa_simple_new");
    p_pa_simple_read = (fn_pa_simple_read)dlsym(h, "pa_simple_read");
    p_pa_simple_write = (fn_pa_simple_write)dlsym(h, "pa_simple_write");
    p_pa_simple_free = (fn_pa_simple_free)dlsym(h, "pa_simple_free");
    void *h2 = dlopen("libpulse.so.0", RTLD_NOW);
    if (h2) p_pa_strerror = (fn_pa_strerror)dlsym(h2, "pa_strerror");
    if (!p_pa_simple_new || !p_pa_simple_read || !p_pa_simple_write || !p_pa_simple_free) {
        fprintf(stderr, "ERROR failed to resolve libpulse-simple symbols\n");
        return -1;
    }
    return 0;
}
#endif /* !_WIN32 */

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
static void bq_highpass(Biquad *b, double fc, double q) {
    double w = 2.0 * M_PI * fc / SAMPLE_RATE, c = cos(w), al = sin(w) / (2.0 * q);
    bq_set(b, (1 + c) / 2, -(1 + c), (1 + c) / 2, 1 + al, -2 * c, 1 - al);
}
static void bq_peak(Biquad *b, double fc, double q, double db) {
    double A = pow(10.0, db / 40.0), w = 2.0 * M_PI * fc / SAMPLE_RATE, c = cos(w), al = sin(w) / (2.0 * q);
    bq_set(b, 1 + al * A, -2 * c, 1 - al * A, 1 + al / A, -2 * c, 1 - al / A);
}
static void bq_lowshelf(Biquad *b, double fc, double q, double db) {
    double A = pow(10.0, db / 40.0), w = 2.0 * M_PI * fc / SAMPLE_RATE, c = cos(w), al = sin(w) / (2.0 * q);
    double s = 2 * sqrt(A) * al;
    bq_set(b, A * ((A + 1) - (A - 1) * c + s), 2 * A * ((A - 1) - (A + 1) * c), A * ((A + 1) - (A - 1) * c - s),
           (A + 1) + (A - 1) * c + s, -2 * ((A - 1) + (A + 1) * c), (A + 1) + (A - 1) * c - s);
}
static void bq_highshelf(Biquad *b, double fc, double q, double db) {
    double A = pow(10.0, db / 40.0), w = 2.0 * M_PI * fc / SAMPLE_RATE, c = cos(w), al = sin(w) / (2.0 * q);
    double s = 2 * sqrt(A) * al;
    bq_set(b, A * ((A + 1) + (A - 1) * c + s), -2 * A * ((A - 1) + (A + 1) * c), A * ((A + 1) + (A - 1) * c - s),
           (A + 1) - (A - 1) * c + s, 2 * ((A - 1) - (A + 1) * c), (A + 1) - (A - 1) * c - s);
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
    int bypass, mon_enable;
    int auto_formant; /* adapt timbre shift to the speaker's measured vocal-tract resonances */
    int auto_gate;    /* gate threshold follows the measured noise floor */
    int auto_level;   /* slow output leveller (keeps loud/quiet speakers consistent) */
    double intonation; /* pitch-contour expansion around the speaker's mean (1 = unchanged) */
    double warp;       /* 0..1 non-uniform (Fant) formant warp on top of the uniform ratio */
    double light;      /* 0..1 lighter vocal weight: adaptive H1 emphasis */
    double breath;     /* 0..1 pulse-synchronous aspiration noise */
    double fric;       /* fricative (s/sh) spectral lift ratio, 1 = off */
    int neural_polish; /* 1 = hybrid DSP + FlashSR neural HF polish (toggleable) */
} Params;

static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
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
    .comp = 0.5,
    .wet = 1.0,
    .mon_gain_db = -8.0,
    .bypass = 0,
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
};
static int g_dirty = 1;
static int g_relearn = 0;
static int g_offline = 0;
static int g_np_force_pipe = 0;
static volatile sig_atomic_t g_running = 1;

static double clampd(double v, double lo, double hi) {
    if (!isfinite(v)) return lo;
    return v < lo ? lo : (v > hi ? hi : v);
}

static int apply_param(const char *key, double v) {
    if (!isfinite(v)) return 0;
    int matched = 1;
    pthread_mutex_lock(&g_lock);
    Params *p = &g_p;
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
    else if (!strcmp(key, "relearn")) { if (v >= 0.5) g_relearn = 1; }
    else matched = 0;
    if (matched) g_dirty = 1;
    pthread_mutex_unlock(&g_lock);
    return matched;
}

static int apply_kv(const char *kv) {
    char key[64];
    const char *eq = strchr(kv, '=');
    if (!eq || eq == kv || (size_t)(eq - kv) >= sizeof(key)) return -1;
    memcpy(key, kv, (size_t)(eq - kv));
    key[eq - kv] = '\0';
    char *end = NULL;
    double val = strtod(eq + 1, &end);
    if (end == eq + 1 || *end != '\0' || !isfinite(val)) return -1;
    return apply_param(key, val) ? 0 : -1;
}

static FILE *fopen_utf8(const char *path, const char *mode) {
#ifdef _WIN32
    wchar_t wpath[4096], wmode[16];
    int wp = MultiByteToWideChar(CP_UTF8, 0, path, -1, wpath, 4096);
    int wm = MultiByteToWideChar(CP_UTF8, 0, mode, -1, wmode, 16);
    if (wp > 0 && wm > 0) return _wfopen(wpath, wmode);
#endif
    return fopen(path, mode);
}

/* ------------------------------------------------------------------ */
/* Monitor (hear yourself) ring + platform audio I/O                   */
/* ------------------------------------------------------------------ */
static struct {
    float buf[MON_RING_CAP];
    unsigned rpos, count;
    pthread_mutex_t lock;
    pthread_cond_t cond;
    char dev[256];
} g_mon = {.lock = PTHREAD_MUTEX_INITIALIZER, .cond = PTHREAD_COND_INITIALIZER};

#ifdef _WIN32
typedef struct {
    float buf[MON_RING_CAP];
    unsigned rpos, count;
    pthread_mutex_t lock;
    pthread_cond_t cond;
} WinRing;

static WinRing g_in_ring = {.lock = PTHREAD_MUTEX_INITIALIZER, .cond = PTHREAD_COND_INITIALIZER};
static WinRing g_out_ring = {.lock = PTHREAD_MUTEX_INITIALIZER, .cond = PTHREAD_COND_INITIALIZER};
static WinRing g_aec_ref = {.lock = PTHREAD_MUTEX_INITIALIZER, .cond = PTHREAD_COND_INITIALIZER};

static void wring_push(WinRing *r, const float *src, unsigned n, unsigned max_keep) {
    pthread_mutex_lock(&r->lock);
    for (unsigned i = 0; i < n; i++) {
        if (r->count >= MON_RING_CAP) {
            r->rpos = (r->rpos + 1) % MON_RING_CAP;
            r->count--;
        }
        r->buf[(r->rpos + r->count) % MON_RING_CAP] = src[i];
        r->count++;
    }
    if (max_keep > 0 && r->count > max_keep) {
        unsigned drop = r->count - max_keep / 2;
        r->rpos = (r->rpos + drop) % MON_RING_CAP;
        r->count -= drop;
    }
    pthread_cond_signal(&r->cond);
    pthread_mutex_unlock(&r->lock);
}

static unsigned wring_pop_nb(WinRing *r, float *dst, unsigned n) {
    pthread_mutex_lock(&r->lock);
    unsigned got = r->count < n ? r->count : n;
    for (unsigned i = 0; i < got; i++) dst[i] = r->buf[(r->rpos + i) % MON_RING_CAP];
    r->rpos = (r->rpos + got) % MON_RING_CAP;
    r->count -= got;
    pthread_mutex_unlock(&r->lock);
    return got;
}

static void win_cap_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)out;
    if (!in || frames == 0) return;
    wring_push(&g_in_ring, (const float *)in, (unsigned)frames, BLOCK_SIZE * 10);
}

static void win_loop_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)out;
    if (!in || frames == 0) return;
    wring_push(&g_aec_ref, (const float *)in, (unsigned)frames, BLOCK_SIZE * 10);
}

static void win_out_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)in;
    float *o = (float *)out;
    float tmp[BLOCK_SIZE];
    ma_uint32 done = 0;
    while (done < frames) {
        ma_uint32 chunk = frames - done;
        if (chunk > BLOCK_SIZE) chunk = BLOCK_SIZE;
        unsigned got = wring_pop_nb(&g_out_ring, tmp, chunk);
        for (unsigned i = 0; i < got; i++) o[2 * (done + i)] = o[2 * (done + i) + 1] = tmp[i];
        for (ma_uint32 i = got; i < chunk; i++) o[2 * (done + i)] = o[2 * (done + i) + 1] = 0.0f;
        done += chunk;
    }
}

static void win_mon_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)in;
    float *o = (float *)out;
    int enabled;
    float gain;
    pthread_mutex_lock(&g_lock);
    enabled = g_p.mon_enable;
    gain = (float)pow(10.0, g_p.mon_gain_db / 20.0);
    pthread_mutex_unlock(&g_lock);
    if (!enabled) {
        memset(o, 0, frames * 2 * sizeof(float));
        pthread_mutex_lock(&g_mon.lock);
        g_mon.count = 0;
        pthread_mutex_unlock(&g_mon.lock);
        return;
    }
    pthread_mutex_lock(&g_mon.lock);
    if (g_mon.count > 2048) {
        unsigned drop = g_mon.count - 1024;
        g_mon.rpos = (g_mon.rpos + drop) % MON_RING_CAP;
        g_mon.count -= drop;
    }
    unsigned got = g_mon.count < frames ? g_mon.count : frames;
    for (unsigned i = 0; i < got; i++) {
        float v = g_mon.buf[(g_mon.rpos + i) % MON_RING_CAP] * gain;
        o[2 * i] = v;
        o[2 * i + 1] = v;
    }
    g_mon.rpos = (g_mon.rpos + got) % MON_RING_CAP;
    g_mon.count -= got;
    pthread_mutex_unlock(&g_mon.lock);
    for (ma_uint32 i = got; i < frames; i++) o[2 * i] = o[2 * i + 1] = 0.0f;
}

/* Minimal 48 kHz mono 16-bit PCM WAV recorder for Windows test recordings */
static struct {
    FILE *fp;
    uint32_t data_bytes;
    pthread_mutex_t lock;
} g_wav = {.lock = PTHREAD_MUTEX_INITIALIZER};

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

static void wav_stop(void) {
    pthread_mutex_lock(&g_wav.lock);
    if (g_wav.fp) {
        fseek(g_wav.fp, 0, SEEK_SET);
        wav_write_header(g_wav.fp, g_wav.data_bytes);
        fclose(g_wav.fp);
        g_wav.fp = NULL;
        g_wav.data_bytes = 0;
    }
    pthread_mutex_unlock(&g_wav.lock);
}

static void wav_start(const char *path) {
    wav_stop();
    pthread_mutex_lock(&g_wav.lock);
    wchar_t wpath[4096];
    int wn = MultiByteToWideChar(CP_UTF8, 0, path, -1, wpath, (int)(sizeof(wpath) / sizeof(wpath[0])));
    FILE *fp = wn > 0 ? _wfopen(wpath, L"wb") : fopen(path, "wb");
    if (fp) {
        wav_write_header(fp, 0);
        g_wav.fp = fp;
        g_wav.data_bytes = 0;
    } else {
        fprintf(stderr, "WARN cannot open recording file: %s\n", path);
        fflush(stderr);
    }
    pthread_mutex_unlock(&g_wav.lock);
}

static void wav_write(const float *mono, int n) {
    int16_t pcm[BLOCK_SIZE];
    if (n <= 0) return;
    if (n > BLOCK_SIZE) n = BLOCK_SIZE;
    pthread_mutex_lock(&g_wav.lock);
    if (g_wav.fp) {
        if ((uint64_t)g_wav.data_bytes + (uint64_t)n * sizeof(int16_t) > (uint64_t)(UINT32_MAX - 36)) {
            pthread_mutex_unlock(&g_wav.lock);
            return;
        }
        for (int i = 0; i < n; i++) {
            float v = mono[i];
            if (!isfinite(v)) v = 0.0f;
            else if (v > 1.0f) v = 1.0f;
            else if (v < -1.0f) v = -1.0f;
            pcm[i] = (int16_t)(v * 32767.0f);
        }
        size_t wr = fwrite(pcm, sizeof(int16_t), (size_t)n, g_wav.fp);
        g_wav.data_bytes += (uint32_t)(wr * sizeof(int16_t));
        if (wr < (size_t)n || ferror(g_wav.fp)) {
            fprintf(stderr, "WARN recording write failed (disk full?)\n");
            fflush(stderr);
            fclose(g_wav.fp);
            g_wav.fp = NULL;
            g_wav.data_bytes = 0;
        }
    }
    pthread_mutex_unlock(&g_wav.lock);
}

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
#endif /* _WIN32 */

static void wake_all(void) {
    pthread_mutex_lock(&g_mon.lock);
    pthread_cond_broadcast(&g_mon.cond);
    pthread_mutex_unlock(&g_mon.lock);
#ifdef _WIN32
    pthread_mutex_lock(&g_in_ring.lock);
    pthread_cond_broadcast(&g_in_ring.cond);
    pthread_mutex_unlock(&g_in_ring.lock);
#endif
}

static void handle_sig(int sig) {
    (void)sig;
    g_running = 0;
}

static void mon_push(const float *mono, int n) {
    pthread_mutex_lock(&g_mon.lock);
    for (int i = 0; i < n; i++) {
        if (g_mon.count >= MON_RING_CAP) break;
        g_mon.buf[(g_mon.rpos + g_mon.count) % MON_RING_CAP] = mono[i];
        g_mon.count++;
    }
    pthread_cond_signal(&g_mon.cond);
    pthread_mutex_unlock(&g_mon.lock);
}

#ifndef _WIN32
static void *monitor_thread(void *arg) {
    (void)arg;
    pa_simple *mon = NULL;
    const pa_sample_spec ss = {PA_SAMPLE_FLOAT32LE, SAMPLE_RATE, 2};
    const pa_buffer_attr attr = {(uint32_t)-1, BLOCK_SIZE * 2 * sizeof(float) * 6, (uint32_t)-1, (uint32_t)-1,
                                 (uint32_t)-1};
    float tmp[BLOCK_SIZE * 2];
    int open_failures = 0;

    while (g_running) {
        pthread_mutex_lock(&g_lock);
        int enabled = g_p.mon_enable;
        float gain = (float)pow(10.0, g_p.mon_gain_db / 20.0);
        pthread_mutex_unlock(&g_lock);

        if (!enabled || g_mon.dev[0] == '\0') {
            if (mon) {
                p_pa_simple_free(mon);
                mon = NULL;
            }
            pthread_mutex_lock(&g_mon.lock);
            g_mon.count = 0;
            pthread_mutex_unlock(&g_mon.lock);
            usleep(20000);
            continue;
        }
        if (!mon) {
            int err = 0;
            mon = p_pa_simple_new(NULL, "N3K0 Voice Changer", PA_STREAM_PLAYBACK, g_mon.dev, "Voice Monitor", &ss,
                                  NULL, &attr, &err);
            if (!mon) {
                if (++open_failures == 1) fprintf(stderr, "WARN monitor device unavailable: %s\n", pa_err(err));
                usleep(500000);
                continue;
            }
            open_failures = 0;
            pthread_mutex_lock(&g_mon.lock);
            g_mon.count = 0;
            pthread_mutex_unlock(&g_mon.lock);
        }

        pthread_mutex_lock(&g_mon.lock);
        while (g_running && g_mon.count < BLOCK_SIZE) {
            struct timespec ts;
            clock_gettime(CLOCK_REALTIME, &ts);
            ts.tv_nsec += 50000000L;
            if (ts.tv_nsec >= 1000000000L) {
                ts.tv_sec++;
                ts.tv_nsec -= 1000000000L;
            }
            if (pthread_cond_timedwait(&g_mon.cond, &g_mon.lock, &ts) == ETIMEDOUT) break;
        }
        if (!g_running || g_mon.count < BLOCK_SIZE) {
            pthread_mutex_unlock(&g_mon.lock);
            continue;
        }
        /* bound monitor latency: clock drift between devices must not accumulate */
        if (g_mon.count > 2048) {
            unsigned drop = g_mon.count - 1024;
            g_mon.rpos = (g_mon.rpos + drop) % MON_RING_CAP;
            g_mon.count -= drop;
        }
        for (int i = 0; i < BLOCK_SIZE; i++) {
            float v = g_mon.buf[(g_mon.rpos + i) % MON_RING_CAP] * gain;
            tmp[2 * i] = v;
            tmp[2 * i + 1] = v;
        }
        g_mon.rpos = (g_mon.rpos + BLOCK_SIZE) % MON_RING_CAP;
        g_mon.count -= BLOCK_SIZE;
        pthread_mutex_unlock(&g_mon.lock);

        int err = 0;
        if (p_pa_simple_write(mon, tmp, sizeof(tmp), &err) < 0) {
            p_pa_simple_free(mon);
            mon = NULL;
        }
    }
    if (mon) p_pa_simple_free(mon);
    return NULL;
}
#endif /* !_WIN32 */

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
        g_running = 0;
        wake_all();
        return;
    }
#ifdef _WIN32
    if (!strcmp(line, "record_stop")) {
        wav_stop();
        return;
    }
    if (!strncmp(line, "record ", 7) && line[7] != '\0') {
        wav_start(line + 7);
        return;
    }
#endif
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
    while (g_running && hIn != INVALID_HANDLE_VALUE && hIn != NULL) {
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
                g_running = 0;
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
            g_running = 0;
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
    while (g_running) {
        int rc = poll(&pfd, 1, 100);
        if (rc < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (rc == 0) continue;
        ssize_t n = read(STDIN_FILENO, buf + len, sizeof(buf) - 1 - len);
        if (n <= 0) { /* parent closed the pipe / died -> stop */
            g_running = 0;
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

/* ------------------------------------------------------------------ */
/* Speaker PitchTracker: fed by Psola's Viterbi F0 (zero duplicate YIN)*/
/* Uses a confidence-weighted leaky log2-F0 histogram median with      */
/* Empirical Bayes cold-start and NO octave-folding lockup.            */
/* ------------------------------------------------------------------ */
#define PT_BINS 96
#define PT_LO_HZ 70.0
#define PT_HI_HZ 520.0
#define PT_INIT_N 18
#define PT_LO_L2 6.1292830169449664  /* log2(70.0) */
#define PT_HI_L2 9.0223678130284540  /* log2(520.0) */

typedef struct {
    double f0_now;
    double est_log2; /* running median of the speaker's voiced pitch (log2 Hz) */
    double iqr_st;   /* interquartile pitch spread (semitones) */
    double hist[PT_BINS];
    double n_eff;    /* effective clean voiced frames in histogram */
    int ready;
    int init_n;
    double f0_hist3[3], f0_med;
    int hist_n, was_voiced;
    /* fast probe for dual-timescale speaker-change detection */
    double probe_log2;
    double probe_n;
} PitchTracker;

static void pt_seed_hist(PitchTracker *t, double l2, double weight) {
    memset(t->hist, 0, sizeof(t->hist));
    double span = (PT_HI_L2 - PT_LO_L2) / PT_BINS;
    double pos = (l2 - PT_LO_L2) / span;
    double sigma_bins = 0.14 / span; /* ~1.7 st Gaussian seed around prior */
    double sum = 0.0;
    for (int b = 0; b < PT_BINS; b++) {
        double d = ((b + 0.5) - pos) / sigma_bins;
        double v = exp(-0.5 * d * d);
        t->hist[b] = v;
        sum += v;
    }
    if (sum > 0.0) {
        double sc = weight / sum;
        for (int b = 0; b < PT_BINS; b++) t->hist[b] *= sc;
    }
    t->n_eff = weight;
    t->est_log2 = l2;
    t->iqr_st = 4.0;
    t->ready = weight >= PT_INIT_N;
    t->init_n = (int)fmin(weight, (double)PT_INIT_N);
    t->probe_log2 = l2;
    t->probe_n = fmin(weight, 20.0);
}

static void pt_init(PitchTracker *t, double f0_init, double conf_init) {
    memset(t, 0, sizeof(*t));
    if (f0_init >= PT_LO_HZ && f0_init <= 500.0) {
        double w = (isfinite(conf_init) && conf_init >= 0.0) ? clampd(conf_init * 240.0, 40.0, 240.0) : 140.0;
        pt_seed_hist(t, log2(f0_init), w);
    }
}

static double pt_quantile(const PitchTracker *t, double q, double total) {
    if (total <= 0.0) return t->est_log2;
    double target = q * total, acc = 0.0;
    double step = (PT_HI_L2 - PT_LO_L2) / PT_BINS;
    for (int b = 0; b < PT_BINS; b++) {
        double h = t->hist[b];
        if (acc + h >= target && h > 1e-12) {
            double frac = clampd((target - acc) / h, 0.0, 1.0);
            return PT_LO_L2 + ((double)b + frac) * step;
        }
        acc += h;
    }
    return PT_HI_L2;
}

static void pt_update_stats(PitchTracker *t) {
    double total = 0.0;
    for (int b = 0; b < PT_BINS; b++) total += t->hist[b];
    t->n_eff = total;
    if (total > 1e-9) {
        t->est_log2 = pt_quantile(t, 0.50, total);
        double q25 = pt_quantile(t, 0.25, total);
        double q75 = pt_quantile(t, 0.75, total);
        t->iqr_st = clampd(12.0 * (q75 - q25), 1.5, 16.0);
    }
}

/* Feed one committed Viterbi frame from Psola (5 ms hop).
 * quality_ok: passes SNR, periodicity, streak & pitch-slope adaptation gates. */
static void pt_feed_frame(PitchTracker *t, double f0, double rf, int quality_ok, int freeze) {
    t->was_voiced = t->f0_now > 0.0;
    t->f0_now = (f0 >= PT_LO_HZ && f0 <= 550.0) ? f0 : 0.0;
    if (t->f0_now <= 0.0) {
        t->f0_med = 0.0;
        t->hist_n = 0;
        return;
    }
    /* 3-point median over consecutive voiced frames for display & RB intonation contour */
    if (!t->was_voiced) t->hist_n = 0;
    t->f0_hist3[t->hist_n % 3] = t->f0_now;
    t->hist_n++;
    if (t->hist_n >= 3) {
        double h0 = t->f0_hist3[0], h1 = t->f0_hist3[1], h2 = t->f0_hist3[2];
        t->f0_med = fmax(fmin(h0, h1), fmin(fmax(h0, h1), h2));
    } else {
        t->f0_med = t->f0_now;
    }
    if (freeze || !quality_ok || t->f0_now >= PT_HI_HZ) return;

    double l = log2(t->f0_now);
    double wt = clampd(rf, 0.5, 1.0);

    /* Fast probe always tracks recent clean voiced pitch (even far from anchor, no octave folding) */
    if (t->probe_n < 1.0) {
        t->probe_log2 = l;
        t->probe_n = 1.0;
    } else {
        double pa = t->probe_n < 25.0 ? 1.0 / (t->probe_n + 1.0) : 0.025; /* ~0.2 s τ */
        t->probe_log2 += pa * (l - t->probe_log2);
        if (t->probe_n < 10000.0) t->probe_n += 1.0;
    }

    /* Confidence-adaptive decay: fast lock early, rock-solid memory once established */
    double decay = 1.0;
    if (t->n_eff >= 300.0) decay = 0.9992;      /* ~6 s effective memory of clean steady frames */
    else if (t->n_eff >= 60.0) decay = 0.9975;  /* ~2 s while refining */
    if (decay < 1.0) {
        for (int b = 0; b < PT_BINS; b++) t->hist[b] *= decay;
    }

    /* 3-bin triangular kernel splat (sub-bin anti-quantization) */
    double span = (PT_HI_L2 - PT_LO_L2) / PT_BINS;
    double pos = (l - PT_LO_L2) / span - 0.5;
    int bi = (int)floor(pos + 0.5);
    if (bi < 0) bi = 0;
    if (bi >= PT_BINS) bi = PT_BINS - 1;
    t->hist[bi] += 0.50 * wt;
    if (bi > 0) t->hist[bi - 1] += 0.25 * wt;
    else t->hist[bi] += 0.25 * wt;
    if (bi + 1 < PT_BINS) t->hist[bi + 1] += 0.25 * wt;
    else t->hist[bi] += 0.25 * wt;
    pt_update_stats(t);
    if (!t->ready) {
        t->init_n = (int)fmin(t->n_eff, (double)PT_INIT_N);
        if (t->n_eff >= PT_INIT_N) t->ready = 1;
    }
}

static void pt_reset(PitchTracker *t) {
    memset(t->hist, 0, sizeof(t->hist));
    t->n_eff = 0.0;
    t->ready = 0;
    t->init_n = 0;
    t->probe_n = 0.0;
    t->probe_log2 = 0.0;
}

/* ------------------------------------------------------------------ */
/* Timbre (vocal-tract) tracker: bandwidth-gated LPC root solving on   */
/* a 16 kHz copy of steady voiced speech. Uses F1..F4 weighted VTL     */
/* dispersion (calibrated to the GM(F1..F3) Hz scale) plus 5 coarse    */
/* vowel-cluster bins so holding a single vowel cannot bias timbre.    */
/* ------------------------------------------------------------------ */
#define TT_DECIM 3
#define TT_SR (SAMPLE_RATE / TT_DECIM)
#define TT_BUF 2048
#define TT_N 512
#define TT_P 18
#define TT_VBINS 4
#define TT_INIT_N 14
#define REF_MALE_GM 1239.0   /* calibrated on Mini LibriSpeech dev-clean-2 (F3/F4 VTL + bin median, Cohen's d=2.83) */
#define REF_FEMALE_GM 1413.0 /* calibrated on Mini LibriSpeech dev-clean-2 */

typedef struct {
    Biquad aa1, aa2;
    float buf[TT_BUF];
    unsigned wpos, filled, phase;
    double est_log2; /* speaker's balanced VTL estimate (log2 Hz, GM(F1..F3) scale) */
    int ready, frames;
    double conf;     /* 0..1 smooth confidence (frames + vowel diversity) */
    /* per-vowel-cluster stats: 0=hi-front, 1=hi-back, 2=lo-front, 3=lo-back, 4=mid-central */
    double bin_est[TT_VBINS];
    double bin_n[TT_VBINS];
    int n_vbins;     /* count of populated vowel bins */
    /* fast probe for dual-timescale speaker-change detection */
    double probe_log2;
    double probe_n;
    /* reflection-coefficient stationarity state */
    double prev_rc[TT_P];
    int has_prev_rc;
    /* latest accepted formant estimates (for Iseli & Alwan H1*-H2* correction) */
    double last_f1, last_b1, last_f2, last_b2, last_f3, last_f4;
    double last_gm;
} TimbreTracker;

static void tt_seed_bins(TimbreTracker *t, double l2, double prior_n) {
    for (int b = 0; b < TT_VBINS; b++) {
        t->bin_est[b] = l2;
        t->bin_n[b] = prior_n;
    }
    t->est_log2 = l2;
    t->probe_log2 = l2;
    t->probe_n = fmin(prior_n * 2.0, 12.0);
    t->n_vbins = TT_VBINS;
    t->ready = 1;
    t->frames = (int)(prior_n * TT_VBINS);
    t->conf = clampd(prior_n / 12.0, 0.25, 0.85);
    t->has_prev_rc = 0;
    t->last_f1 = t->last_b1 = t->last_f2 = t->last_b2 = t->last_f3 = t->last_f4 = 0.0;
    t->last_gm = 0.0;
}

static void tt_init(TimbreTracker *t, double gm_init, double conf_init) {
    memset(t, 0, sizeof(*t));
    bq_lowpass_sr(&t->aa1, 6200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&t->aa2, 6200.0, 1.3066, SAMPLE_RATE);
    if (gm_init >= 800.0 && gm_init <= 2200.0) {
        double pn = (isfinite(conf_init) && conf_init >= 0.0) ? clampd(conf_init * 12.0, 4.0, 12.0) : 8.0;
        tt_seed_bins(t, log2(gm_init), pn);
    }
}

static void tt_reset(TimbreTracker *t) {
    t->ready = 0;
    t->frames = 0;
    t->conf = 0.0;
    t->n_vbins = 0;
    t->probe_n = 0.0;
    t->probe_log2 = 0.0;
    t->has_prev_rc = 0;
    t->last_f1 = t->last_b1 = t->last_f2 = t->last_b2 = t->last_f3 = t->last_f4 = 0.0;
    t->last_gm = 0.0;
    for (int b = 0; b < TT_VBINS; b++) {
        t->bin_est[b] = 0.0;
        t->bin_n[b] = 0.0;
    }
}

static inline void tt_feed(TimbreTracker *t, double x) {
    double y = bq_run(&t->aa2, bq_run(&t->aa1, x));
    if (++t->phase >= TT_DECIM) {
        t->phase = 0;
        t->buf[t->wpos] = (float)y;
        t->wpos = (t->wpos + 1) % TT_BUF;
        if (t->filled < TT_BUF) t->filled++;
    }
}

/* Recompute balanced VTL estimate (median across populated scale-invariant vowel bins) */
static int cmp_double_v(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static void tt_recompute(TimbreTracker *t) {
    double bvals[TT_VBINS];
    int nb = 0, nv = 0;
    double raw_num = 0.0, raw_den = 0.0, tot_n = 0.0, cov_sum = 0.0;
    for (int b = 0; b < TT_VBINS; b++) {
        if (t->bin_n[b] > 0.0) {
            raw_num += t->bin_n[b] * t->bin_est[b];
            raw_den += t->bin_n[b];
            tot_n += t->bin_n[b];
            double w = clampd((t->bin_n[b] - 1.0) / 6.0, 0.0, 1.0);
            cov_sum += w;
            if (t->bin_n[b] >= 3.0) {
                bvals[nb++] = t->bin_est[b];
                nv++;
            }
        }
    }
    t->n_vbins = nv;
    if (nb > 0) {
        qsort(bvals, (size_t)nb, sizeof(double), cmp_double_v);
        t->est_log2 = (nb & 1) ? bvals[nb / 2] : 0.5 * (bvals[nb / 2 - 1] + bvals[nb / 2]);
    } else if (raw_den > 1e-6) {
        t->est_log2 = raw_num / raw_den;
    }
    if (tot_n >= (double)TT_INIT_N || (nv >= 2 && tot_n >= 8.0)) t->ready = 1;
    double cnt = clampd(tot_n / 60.0, 0.0, 1.0);
    double cov = clampd(cov_sum / 2.5, 0.0, 1.0);
    t->conf = t->ready ? clampd(0.55 * cnt + 0.45 * cov, 0.15, 1.0) : 0.0;
}

typedef struct {
    double f, bw;
} Pole;

static int cmp_pole(const void *a, const void *b) {
    double x = ((const Pole *)a)->f, y = ((const Pole *)b)->f;
    return (x > y) - (x < y);
}

/* Aberth-Ehrlich solver for monic polynomial z^P + a[1]*z^(P-1) + ... + a[P] = 0 */
static void lpc_roots(const double a[TT_P + 1], double rr[TT_P], double ri[TT_P]) {
    for (int k = 0; k < TT_P; k++) {
        double ang = 2.0 * M_PI * k / TT_P + 0.1234567;
        rr[k] = 0.85 * cos(ang);
        ri[k] = 0.85 * sin(ang);
    }
    for (int it = 0; it < 32; it++) {
        double max_step = 0.0;
        for (int k = 0; k < TT_P; k++) {
            double zr = rr[k], zi = ri[k];
            double pr = 1.0, pi = 0.0, dpr = 0.0, dpi = 0.0;
            for (int j = 1; j <= TT_P; j++) {
                double ndpr = dpr * zr - dpi * zi + pr;
                double ndpi = dpr * zi + dpi * zr + pi;
                dpr = ndpr;
                dpi = ndpi;
                double npr = pr * zr - pi * zi + a[j];
                double npi = pr * zi + pi * zr;
                pr = npr;
                pi = npi;
            }
            double dp2 = dpr * dpr + dpi * dpi;
            if (dp2 < 1e-24) continue;
            double wr = (pr * dpr + pi * dpi) / dp2;
            double wi = (pi * dpr - pr * dpi) / dp2;
            double sr = 0.0, si = 0.0;
            for (int j = 0; j < TT_P; j++) {
                if (j == k) continue;
                double dr = zr - rr[j], di = zi - ri[j];
                double d2 = dr * dr + di * di;
                if (d2 > 1e-20) {
                    sr += dr / d2;
                    si -= di / d2;
                }
            }
            double qr = 1.0 - (wr * sr - wi * si);
            double qi = -(wr * si + wi * sr);
            double q2 = qr * qr + qi * qi;
            if (q2 < 1e-24) continue;
            double dzr = (wr * qr + wi * qi) / q2;
            double dzi = (wi * qr - wr * qi) / q2;
            double st = hypot(dzr, dzi);
            if (st > 0.5) {
                dzr *= 0.5 / st;
                dzi *= 0.5 / st;
                st = 0.5;
            }
            rr[k] -= dzr;
            ri[k] -= dzi;
            if (st > max_step) max_step = st;
        }
        if (max_step < 1e-6) break;
    }
}

static double lpc_env_db(const double a[TT_P + 1], double f) {
    double w = 2.0 * M_PI * f / TT_SR;
    double re = 0.0, im = 0.0;
    for (int j = 0; j <= TT_P; j++) {
        re += a[j] * cos(j * w);
        im -= a[j] * sin(j * w);
    }
    return -10.0 * log10(re * re + im * im + 1e-20);
}

/* Scale-invariant vowel binning using (F1/F3, F2/F3) ratios (VTL-independent!) */
static int tt_vowel_bin(double f1, double f2, double f3) {
    double r1 = f1 / f3;
    double r2 = f2 / f3;
    if (r1 < 0.20) return (r2 >= 0.62) ? 0 : 1; /* high-front vs high-back */
    return (r2 >= 0.56) ? 2 : 3;                /* low-front vs low-back */
}

/* returns 1 if a steady oral vowel frame was accepted.
 * delay_samples: offset backwards from buffer head in 48 kHz samples to align with PSOLA's frame. */
static int tt_analyze(TimbreTracker *t, double f0_now, int delay_samples) {
    unsigned off = (unsigned)clampd((double)delay_samples / TT_DECIM, 0.0, (double)(TT_BUF - TT_N - 2));
    if (t->filled < TT_N + 1 + off) return 0;
    double x[TT_N], r[TT_P + 1], a[TT_P + 1], tmp[TT_P + 1], rc[TT_P];
    unsigned start = (t->wpos + TT_BUF - TT_N - 1 - off) % TT_BUF;
    double prev = t->buf[start];
    for (int i = 0; i < TT_N; i++) {
        double s = t->buf[(start + 1 + (unsigned)i) % TT_BUF];
        double w = 0.54 - 0.46 * cos(2.0 * M_PI * i / (TT_N - 1));
        x[i] = (s - 0.97 * prev) * w; /* pre-emphasis + Hamming */
        prev = s;
    }
    for (int k = 0; k <= TT_P; k++) {
        double s = 0.0;
        for (int i = k; i < TT_N; i++) s += x[i] * x[i - k];
        r[k] = s;
    }
    if (r[0] < 1e-10) return 0;
    r[0] *= 1.0001;
    for (int k = 1; k <= TT_P; k++) r[k] *= exp(-0.5 * pow(2.0 * M_PI * 60.0 * k / TT_SR, 2));

    /* Levinson-Durbin */
    double err = r[0];
    memset(a, 0, sizeof(a));
    a[0] = 1.0;
    for (int i = 1; i <= TT_P; i++) {
        double acc = r[i];
        for (int j = 1; j < i; j++) acc += a[j] * r[i - j];
        double k = -acc / err;
        if (fabs(k) >= 0.999) return 0;
        rc[i - 1] = k;
        memcpy(tmp, a, sizeof(a));
        for (int j = 1; j < i; j++) a[j] = tmp[j] + k * tmp[i - j];
        a[i] = k;
        err *= (1.0 - k * k);
        if (err <= 0.0) return 0;
    }

    /* Reflection-coefficient stationarity screen: prefer steady vowel nuclei over transitions */
    double rc_delta = 0.0;
    if (t->has_prev_rc) {
        for (int i = 0; i < TT_P; i++) rc_delta += fabs(rc[i] - t->prev_rc[i]);
        rc_delta /= TT_P;
    }
    memcpy(t->prev_rc, rc, sizeof(rc));
    int was_has = t->has_prev_rc;
    t->has_prev_rc = 1;
    if (was_has && rc_delta > 0.14) return 0; /* fast consonant-vowel transition */

    /* Exact LPC roots -> frequency + bandwidth */
    double rr[TT_P], ri[TT_P];
    lpc_roots(a, rr, ri);
    Pole poles[TT_P];
    int np = 0;
    const double f_lo = fmax(220.0, 1.15 * f0_now);
    for (int k = 0; k < TT_P; k++) {
        if (ri[k] <= 1e-6) continue;
        double mag = hypot(rr[k], ri[k]);
        if (mag < 0.70 || mag > 0.999) continue;
        double f = atan2(ri[k], rr[k]) * TT_SR / (2.0 * M_PI);
        double bw = -log(mag) * TT_SR / M_PI;
        if (f < f_lo || f > 5400.0 || bw > 680.0) continue;
        poles[np].f = f;
        poles[np].bw = bw;
        np++;
    }
    if (np < 3) return 0;
    qsort(poles, (size_t)np, sizeof(Pole), cmp_pole);

    Pole F1 = {0, 0}, F2 = {0, 0}, F3 = {0, 0}, F4 = {0, 0};
    for (int i = 0; i < np; i++) {
        double f = poles[i].f, bw = poles[i].bw;
        if (!F1.f) {
            if (f <= 1050.0 && bw <= 420.0) F1 = poles[i];
        } else if (!F2.f) {
            if (f >= fmax(F1.f + 250.0, 620.0) && f <= 3000.0 && bw <= 500.0) F2 = poles[i];
        } else if (!F3.f) {
            if (f >= fmax(F2.f + 300.0, 1650.0) && f <= 4100.0 && bw <= 580.0) F3 = poles[i];
        } else if (!F4.f) {
            if (f >= fmax(F3.f + 380.0, 2750.0) && f <= 5400.0 && bw <= 680.0) F4 = poles[i];
        }
    }
    if (!F1.f || !F2.f || !F3.f) return 0;

    /* Nasal murmur screen (/m, n, ng/) & noise-floor ghost-pole rejection for F3/F4 */
    double e1 = lpc_env_db(a, F1.f);
    double e2 = lpc_env_db(a, F2.f);
    if (F1.f < 430.0 && e1 - e2 > 22.0) return 0;
    double e3 = lpc_env_db(a, F3.f);
    if (e3 < e1 - 34.0) return 0;
    if (F4.f > 0.0 && lpc_env_db(a, F4.f) < e3 - 18.0) F4.f = 0.0;

    /* Vowel-robust VTL estimate using upper formants F3 & F4 mapped to GM(F1..F3) Hz scale
     * (measured on Mini LibriSpeech dev-clean-2: F/M=1.174, Cohen's d=3.00 vs 2.32 for raw GM123). */
    const double gm_offset = 0.3022926947; /* log2((0.5 * 1.5 * 2.5)^(1/3)) */
    double g;
    if (F4.f > 0.0) {
        g = 0.50 * log2(F3.f / 2.5) + 0.50 * log2(F4.f / 3.5) + gm_offset;
    } else {
        g = log2(F3.f / 2.5) + gm_offset;
    }

    /* Fast probe always tracks recent clean vowel VTL (used by joint speaker-change detector) */
    if (t->probe_n < 1.0) {
        t->probe_log2 = g;
        t->probe_n = 1.0;
    } else {
        double pa = t->probe_n < 10.0 ? 1.0 / (t->probe_n + 1.0) : 0.09; /* ~0.25 s τ */
        t->probe_log2 += pa * (g - t->probe_log2);
        if (t->probe_n < 10000.0) t->probe_n += 1.0;
    }

    /* Update ONLY the matching scale-invariant vowel cluster bin (anti-repetition / vowel balancing) */
    int bin = tt_vowel_bin(F1.f, F2.f, F3.f);
    if (t->bin_n[bin] < 1.0) {
        t->bin_est[bin] = g;
        t->bin_n[bin] = 1.0;
    } else {
        /* Reject wild single-frame outliers once the bin is established */
        if (t->bin_n[bin] >= 6.0 && fabs(g - t->bin_est[bin]) > 0.45) return 0;
        double ba = 1.0 / fmin(t->bin_n[bin] + 1.0, 45.0);
        t->bin_est[bin] += ba * (g - t->bin_est[bin]);
        if (t->bin_n[bin] < 120.0) t->bin_n[bin] += 1.0;
    }
    t->last_f1 = F1.f;
    t->last_b1 = F1.bw;
    t->last_f2 = F2.f;
    t->last_b2 = F2.bw;
    t->last_f3 = F3.f;
    t->last_f4 = F4.f;
    t->last_gm = pow(2.0, g);
    if (t->frames < 100000) t->frames++;
    tt_recompute(t);
    return 1;
}

/* ------------------------------------------------------------------ */
/* Source-filter stage (STFT 1024 / hop 256, sqrt-Hann, OLA).          */
/* Works on the band-split output of the stretchers and adds what a    */
/* pitch/formant shifter cannot do on its own:                         */
/*  - non-uniform (Fant / Peterson-Barney) formant warp: the female /  */
/*    male formant ratio depends on frequency (F2 of front vowels      */
/*    moves most, back-vowel F2 least); applied as a residual envelope */
/*    warp on top of the speech engine's uniform formant scale        */
/*  - lighter vocal weight: adaptive H1 emphasis towards a target      */
/*    H1-H2 (female voices have a stronger fundamental)                */
/*  - breathiness: envelope-shaped aspiration noise above ~2 kHz,      */
/*    amplitude-modulated synchronously with the output pitch          */
/*  - fricative lift: unvoiced s/sh spectra moved up (female /s/ is    */
/*    higher)                                                          */
/* Envelope: cepstral smoothing with a pitch-adaptive lifter.          */
/* Latency: SF_N - SF_HOP samples.                                     */
/* ------------------------------------------------------------------ */
#define SF_N 1024
#define SF_HOP 256
#define SF_NB (SF_N / 2 + 1)
#define SF_LAT (SF_N - SF_HOP)

typedef struct {
    double re, im;
} Cpx;

static Cpx sf_tw[SF_N / 2];
static int sf_bitrev[SF_N];

static void fft_init(void) {
    for (int k = 0; k < SF_N / 2; k++) {
        sf_tw[k].re = cos(-2.0 * M_PI * k / SF_N);
        sf_tw[k].im = sin(-2.0 * M_PI * k / SF_N);
    }
    int bits = 0;
    while ((1 << bits) < SF_N) bits++;
    for (int i = 0; i < SF_N; i++) {
        int r = 0;
        for (int b = 0; b < bits; b++)
            if (i & (1 << b)) r |= 1 << (bits - 1 - b);
        sf_bitrev[i] = r;
    }
}

/* radix-2 complex FFT of size SF_N; inverse includes the 1/N scaling */
static void fft(Cpx *x, int inverse) {
    for (int i = 0; i < SF_N; i++) {
        int j = sf_bitrev[i];
        if (i < j) {
            Cpx t = x[i];
            x[i] = x[j];
            x[j] = t;
        }
    }
    for (int len = 2; len <= SF_N; len <<= 1) {
        int half = len / 2, step = SF_N / len;
        for (int i = 0; i < SF_N; i += len) {
            for (int j = 0; j < half; j++) {
                Cpx w = sf_tw[j * step];
                if (inverse) w.im = -w.im;
                Cpx u = x[i + j], v = x[i + j + half];
                Cpx t = {v.re * w.re - v.im * w.im, v.re * w.im + v.im * w.re};
                x[i + j].re = u.re + t.re;
                x[i + j].im = u.im + t.im;
                x[i + j + half].re = u.re - t.re;
                x[i + j + half].im = u.im - t.im;
            }
        }
    }
    if (inverse)
        for (int i = 0; i < SF_N; i++) {
            x[i].re /= SF_N;
            x[i].im /= SF_N;
        }
}

typedef struct {
    double formant;   /* uniform ratio already applied by PSOLA (or full ratio in CepStage) */
    double warp;      /* 0..1.5 non-uniformity */
    double light;     /* 0..1 */
    double h1_target; /* dB */
    double breath;    /* 0..1 */
    double fric;      /* ratio */
    double min_rms;   /* frames below this are left untouched */
    int adapt_light;  /* 1 = adapt H1*-H2* via slow EMA, 0 = fixed shift from light slider */
    int voice_mode;   /* MODE_FEM boosts H1; MODE_MASC attenuates H1 (heavier vocal weight) */
    double f1, b1, f2, b2; /* input formant estimates for Iseli & Alwan H1*-H2* correction */
    double vtl_scale; /* speaker-anchored Peterson & Barney frequency scale (gm / 1239) */
    double gci_phase; /* glottal cycle phase (0..2pi) at block start for cycle-locked breath */
    double gci_step;  /* radians per sample */
    int use_gci_sync;
    int use_minph;
    double tilt_db_oct; /* glottal spectral tilt (LF Rd-style) coupled to light */
    int track_voicing;  /* keep cepstral voicing detection active on flat input (e.g. auto_level) */
} SFCtl;

typedef struct {
    double win[SF_N];
    double hist[SF_N];
    double newbuf[SF_HOP];
    int fill;
    double ola[SF_N], nola[SF_N];
    double gs[SF_NB];
    double rtab[SF_NB], ftab[SF_NB];
    double tab_formant, tab_warp, tab_fric, tab_vtl;
    double h12_ema;
    double phase, mod_f0, mod_amp;
    double prev_rms;
    int prev_voiced;
    uint32_t rng;
    double f0, voicing;
    int voiced, fricative;
    long frames, voiced_frames, fric_frames;
    double h1_boost_db;
} SFStage;

/* Female/male formant ratio as a function of frequency, from Peterson & Barney (1952)
 * vowel means: F1 region ~1.14, back-vowel F2 ~1.11, front-vowel F2 ~1.23, F3 ~1.17,
 * higher resonances progressively less. */
static const double PB_F[] = {0, 200, 500, 800, 1100, 1400, 1800, 2300, 2700, 3200, 4000, 5000, 6000};
static const double PB_R[] = {1.14, 1.14, 1.14, 1.15, 1.115, 1.17, 1.23, 1.22, 1.18, 1.15, 1.10, 1.06, 1.04};
#define PB_N (int)(sizeof(PB_F) / sizeof(PB_F[0]))
#define PB_MEAN 1.16

static double pb_ratio(double f) {
    if (f <= PB_F[0]) return PB_R[0];
    for (int i = 1; i < PB_N; i++)
        if (f <= PB_F[i]) {
            double t = (f - PB_F[i - 1]) / (PB_F[i] - PB_F[i - 1]);
            return PB_R[i - 1] + t * (PB_R[i] - PB_R[i - 1]);
        }
    return PB_R[PB_N - 1];
}

static double smoothstep(double a, double b, double x) {
    double t = clampd((x - a) / (b - a), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

static double formant_resp_db(double f, double Fk, double Bk) {
    if (Fk <= 0.0 || Bk <= 0.0) return 0.0;
    double r = exp(-M_PI * Bk / SAMPLE_RATE);
    double w = 2.0 * M_PI * f / SAMPLE_RATE;
    double wk = 2.0 * M_PI * Fk / SAMPLE_RATE;
    double num = 1.0 - 2.0 * r * cos(wk) + r * r;
    double d1 = 1.0 - 2.0 * r * cos(w - wk) + r * r;
    double d2 = 1.0 - 2.0 * r * cos(w + wk) + r * r;
    return 10.0 * log10((num * num) / fmax(d1 * d2, 1e-20));
}

static void sf_init(SFStage *s) {
    memset(s, 0, sizeof(*s));
    for (int n = 0; n < SF_N; n++) s->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / SF_N)); /* periodic sqrt-Hann */
    s->rng = 0x9E3779B9u;
    s->h12_ema = 10.0;
    s->tab_formant = s->tab_warp = s->tab_fric = s->tab_vtl = -1.0;
    for (int k = 0; k < SF_NB; k++) s->rtab[k] = s->ftab[k] = k;
}

static void sf_reset(SFStage *s) {
    memset(s->hist, 0, sizeof(s->hist));
    memset(s->newbuf, 0, sizeof(s->newbuf));
    memset(s->ola, 0, sizeof(s->ola));
    memset(s->nola, 0, sizeof(s->nola));
    memset(s->gs, 0, sizeof(s->gs));
    s->fill = 0;
    s->prev_rms = 0.0;
    s->prev_voiced = 0;
    s->phase = 0.0;
    s->mod_f0 = 0.0;
    s->h1_boost_db = 0.0;
}

static void sf_tables(SFStage *s, const SFCtl *c) {
    double vtl = clampd(c->vtl_scale > 0.0 ? c->vtl_scale : 1.0, 0.82, 1.22);
    if (fabs(c->formant - s->tab_formant) < 1e-4 && fabs(c->warp - s->tab_warp) < 1e-4 &&
        fabs(c->fric - s->tab_fric) < 1e-4 && fabs(vtl - s->tab_vtl) < 5e-3)
        return;
    const double Fu = c->formant;
    for (int k = 0; k < SF_NB; k++) {
        double f = (double)k * SAMPLE_RATE / SF_N;
        /* Speaker-anchored Peterson & Barney frequency shape */
        double f_ref = f / vtl;
        double w;
        if (Fu >= 1.0) {
            double shape = (pb_ratio(f_ref) - 1.0) / (PB_MEAN - 1.0);
            w = 1.0 + (Fu - 1.0) * (1.0 + c->warp * (shape - 1.0));
        } else {
            /* log-domain inverse for masculinization: front-vowel F2 drops most, back-vowel F2 least */
            double shape_log = log(pb_ratio(f_ref)) / log(PB_MEAN);
            w = exp(log(Fu) * (1.0 + c->warp * (shape_log - 1.0)));
        }
        double r = w / Fu;                                  /* residual relative to the uniform shift */
        r = 1.0 + (r - 1.0) * (1.0 - smoothstep(4500.0, 5500.0, f)); /* leave the high band alone */
        s->rtab[k] = (f / r) * SF_N / SAMPLE_RATE;
        double sr = 1.0 + (c->fric - 1.0) * smoothstep(1500.0, 2500.0, f);
        s->ftab[k] = (f / sr) * SF_N / SAMPLE_RATE;
    }
    s->tab_formant = c->formant;
    s->tab_warp = c->warp;
    s->tab_fric = c->fric;
    s->tab_vtl = vtl;
}

static inline double interp_bin(const double *a, double pos) {
    if (pos <= 0.0) return a[0];
    if (pos >= SF_NB - 1) return a[SF_NB - 1];
    int i = (int)pos;
    double t = pos - i;
    return a[i] + t * (a[i + 1] - a[i]);
}

static inline double sf_rand(SFStage *s) { /* uniform [0,1) */
    s->rng ^= s->rng << 13;
    s->rng ^= s->rng >> 17;
    s->rng ^= s->rng << 5;
    return (s->rng >> 8) * (1.0 / 16777216.0);
}

static void sf_frame(SFStage *s, const SFCtl *c) {
    static Cpx X[SF_N], C[SF_N], Z[SF_N];
    static double logm[SF_NB], env[SF_NB], G[SF_NB], cep[SF_N];
    double e = 0.0;
    for (int n = 0; n < SF_N; n++) {
        X[n].re = s->hist[n] * s->win[n];
        X[n].im = 0.0;
        e += s->hist[n] * s->hist[n];
    }
    double rms = sqrt(e / SF_N);
    fft(X, 0);
    double e_tot = 1e-20, e_hf = 0.0;
    for (int k = 0; k < SF_NB; k++) {
        double p = X[k].re * X[k].re + X[k].im * X[k].im;
        logm[k] = 0.5 * log(p + 1e-18);
        e_tot += p;
        if (k * (double)SAMPLE_RATE / SF_N > 3000.0) e_hf += p;
    }
    /* real cepstrum */
    for (int k = 0; k < SF_N; k++) {
        C[k].re = logm[k <= SF_N / 2 ? k : SF_N - k];
        C[k].im = 0.0;
    }
    fft(C, 1);
    for (int n = 0; n < SF_N; n++) cep[n] = C[n].re;

    /* cepstral pitch + voicing (output-aligned, so H1 and breath modulation match exactly) */
    const int qlo = SAMPLE_RATE / 700, qhi = SAMPLE_RATE / 75;
    int qb = qlo;
    for (int q = qlo + 1; q <= qhi; q++)
        if (cep[q] > cep[qb]) qb = q;
    /* prefer true fundamental over 2*T0 / 3*T0 subharmonic peak */
    while (qb / 2 >= qlo && cep[qb / 2] >= 0.70 * cep[qb]) qb /= 2;
    double vpk = cep[qb];
    double qf = qb;
    if (qb > qlo && qb < qhi) {
        double a = cep[qb - 1], b = cep[qb], cc = cep[qb + 1], den = a - 2 * b + cc;
        if (fabs(den) > 1e-12) qf = qb + clampd(0.5 * (a - cc) / den, -0.5, 0.5);
    }
    int active = rms > c->min_rms;
    s->voiced = active && vpk > SF_VTHR;
    s->voicing = vpk;
    s->f0 = s->voiced ? SAMPLE_RATE / qf : 0.0;
    s->fricative = active && !s->voiced && (e_hf / e_tot) > 0.45;
    s->frames++;
    if (s->voiced) s->voiced_frames++;
    if (s->fricative) s->fric_frames++;

    /* spectral envelope by liftering (cut below the pitch period) */
    int L = s->voiced ? (int)clampd(0.55 * qf, 30.0, 120.0) : 40;
    for (int n = 0; n < SF_N; n++) {
        int q = n <= SF_N / 2 ? n : SF_N - n;
        double w = 0.0;
        if (q < L) w = (q < L * 3 / 4) ? 1.0 : 0.5 + 0.5 * cos(M_PI * (q - L * 3 / 4) / (L / 4.0));
        C[n].re = cep[n] * w;
        C[n].im = 0.0;
    }
    fft(C, 0);
    for (int k = 0; k < SF_NB; k++) env[k] = C[k].re;

    /* ---- gains (log domain, nepers) ---- */
    memset(G, 0, sizeof(G));
    sf_tables(s, c);
    if (c->light <= 0.0 || !s->voiced) s->h1_boost_db = 0.0;
    if (s->voiced) {
        if (fabs(c->formant - 1.0) > 1e-3 && c->warp > 0.0)
            for (int k = 1; k < SF_NB; k++) G[k] += interp_bin(env, s->rtab[k]) - env[k];
        if (c->light > 0.0) {
            double bf = s->f0 * SF_N / SAMPLE_RATE;
            double delta_db = 0.0;
            if (c->adapt_light) {
                /* Measure F1/F2-corrected H1*-H2* on open/mid voiced vowels with a slow speaker-level τ */
                double f1_out = c->f1 * c->formant;
                double b1_out = c->b1 * c->formant;
                double f2_out = c->f2 * c->formant;
                double b2_out = c->b2 * c->formant;
                if (s->voicing > 0.10 && rms > 1.5 * c->min_rms && f1_out > 2.0 * s->f0 && b1_out > 0.0) {
                    double h1 = -1e9, h2 = -1e9;
                    int h1_lo = (int)(bf * 0.8), h1_hi = (int)(bf * 1.2) + 1;
                    int h2_lo = (int)(bf * 1.8), h2_hi = (int)(bf * 2.2) + 1;
                    if (h1_lo < 1) h1_lo = 1;
                    if (h2_lo <= h1_hi) h2_lo = h1_hi + 1;
                    for (int k = h1_lo; k <= h1_hi && k < SF_NB; k++) h1 = fmax(h1, logm[k]);
                    for (int k = h2_lo; k <= h2_hi && k < SF_NB; k++) h2 = fmax(h2, logm[k]);
                    if (h1 > -1e8 && h2 > -1e8) {
                        double h12_raw = 8.6859 * (h1 - h2);
                        double corr = (formant_resp_db(s->f0, f1_out, b1_out) + formant_resp_db(s->f0, f2_out, b2_out)) -
                                      (formant_resp_db(2.0 * s->f0, f1_out, b1_out) +
                                       formant_resp_db(2.0 * s->f0, f2_out, b2_out));
                        double h12_star = h12_raw - corr;
                        if (isfinite(h12_star) && h12_star > -30.0 && h12_star < 40.0)
                            s->h12_ema += 0.002 * (h12_star - s->h12_ema);
                    }
                }
                if (c->voice_mode == MODE_MASC)
                    delta_db = -clampd(s->h12_ema - c->h1_target, 0.0, 6.0) * c->light;
                else
                    delta_db = clampd(c->h1_target - s->h12_ema, 0.0, 6.0) * c->light;
            } else {
                /* fixed, non-drifting H1 shift when "Adapt to my voice" is turned off */
                delta_db = (c->voice_mode == MODE_MASC ? -6.0 : 6.0) * c->light;
            }
            s->h1_boost_db = delta_db;
            if (fabs(delta_db) > 0.05)
                for (int k = 1; k < SF_NB; k++) {
                    double z = log2(((double)k / bf)) / 0.30;
                    if (fabs(z) < 4.0) G[k] += delta_db / 8.6859 * exp(-0.5 * z * z);
                }
            /* Gentle glottal spectral tilt (LF Rd-style slope across ~120 Hz - 6.2 kHz, smooth taper) */
            if (fabs(c->tilt_db_oct) > 0.01) {
                for (int k = 1; k < SF_NB; k++) {
                    double f = (double)k * SAMPLE_RATE / SF_N;
                    double oct = clampd(log2(f / 700.0), -1.6, 2.6);
                    double env_w = smoothstep(120.0, 260.0, f) * (1.0 - smoothstep(4200.0, 6200.0, f));
                    G[k] += (c->tilt_db_oct * oct * env_w) / 8.6859;
                }
            }
        }
    } else if (s->fricative && fabs(c->fric - 1.0) > 0.0005) {
        for (int k = 1; k < SF_NB; k++) G[k] += interp_bin(env, s->ftab[k]) - env[k];
    }
    const double gmax = 10.0 / 8.6859;
    /* Transient-aware smoothing: react fast on voicing flips or sharp consonant/vowel onsets */
    int onset = (s->voiced != s->prev_voiced) || (s->prev_rms > 1e-5 && rms > 2.0 * s->prev_rms);
    double g_alpha = onset ? 0.90 : 0.65;
    s->prev_voiced = s->voiced;
    s->prev_rms = rms;
    for (int k = 0; k < SF_NB; k++) {
        double g = clampd(G[k], -gmax, gmax);
        s->gs[k] = (1.0 - g_alpha) * s->gs[k] + g_alpha * g;
    }

    /* ---- apply (minimum-phase via real cepstrum folding to eliminate pre-echo) and resynthesise ---- */
    static double X_hf_pow[SF_NB];
    if (c->use_minph) {
        for (int k = 0; k < SF_N; k++) {
            C[k].re = s->gs[k <= SF_N / 2 ? k : SF_N - k];
            C[k].im = 0.0;
        }
        fft(C, 1);
        for (int n = 1; n < SF_N / 2; n++) {
            C[n].re *= 2.0;
            C[n].im = 0.0;
        }
        for (int n = SF_N / 2 + 1; n < SF_N; n++) {
            C[n].re = 0.0;
            C[n].im = 0.0;
        }
        C[0].im = 0.0;
        C[SF_N / 2].im = 0.0;
        fft(C, 0);
        for (int k = 0; k < SF_NB; k++) {
            double mag = exp(C[k].re);
            double gr = mag * cos(C[k].im), gi = mag * sin(C[k].im);
            double xr = X[k].re, xi = X[k].im;
            X[k].re = xr * gr - xi * gi;
            X[k].im = xr * gi + xi * gr;
            X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
        }
    } else {
        for (int k = 0; k < SF_NB; k++) {
            double g = exp(s->gs[k]);
            X[k].re *= g;
            X[k].im *= g;
            X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
        }
    }
    for (int k = 1; k < SF_N / 2; k++) {
        X[SF_N - k].re = X[k].re;
        X[SF_N - k].im = -X[k].im;
    }
    fft(X, 1);
    for (int n = 0; n < SF_N; n++) s->ola[n] += X[n].re * s->win[n] * 0.5;

    /* ---- aspiration noise (voiced frames only) ---- */
    double vamt = s->voiced ? clampd((s->voicing - SF_VTHR) / SF_VTHR, 0.0, 1.0) : 0.0;
    if (c->breath > 0.0 && vamt > 0.0) {
        /* noise follows the spectral envelope shape; its level is set relative to the actual voice
         * energy in 2-8 kHz (log-cepstral envelopes sit far below harmonic peaks, so an absolute
         * envelope scale would be inaudible). breath=1 -> aspiration as loud as the harmonics there. */
        double e_voice = 0.0, e_shape = 0.0;
        static double shp[SF_NB];
        for (int k = 1; k < SF_NB; k++) {
            double f = (double)k * SAMPLE_RATE / SF_N;
            double hp = smoothstep(1800.0, 3500.0, f) * (1.0 - smoothstep(13000.0, 18000.0, f));
            shp[k] = hp > 0.0 ? exp(env[k] + s->gs[k]) * hp : 0.0;
            if (f >= 2000.0 && f <= 8000.0) {
                e_voice += X_hf_pow[k];
                e_shape += shp[k] * shp[k];
            }
        }
        double ratio_db = -20.0 + 20.0 * c->breath; /* breath=1: aspiration as strong as the harmonics in 2-8 kHz */
        double scale = e_shape > 1e-30 ? sqrt(e_voice * pow(10.0, ratio_db / 10.0) / e_shape) * (0.5 + 0.5 * vamt) : 0.0;
        Z[0].re = Z[0].im = 0.0;
        for (int k = 1; k < SF_NB; k++) {
            double mag = shp[k] * scale;
            double ph = 2.0 * M_PI * sf_rand(s);
            Z[k].re = mag * cos(ph);
            Z[k].im = mag * sin(ph);
        }
        Z[SF_N / 2].re = shp[SF_N / 2] * scale;
        Z[SF_N / 2].im = 0.0;
        for (int k = 1; k < SF_N / 2; k++) {
            Z[SF_N - k].re = Z[k].re;
            Z[SF_N - k].im = -Z[k].im;
        }
        fft(Z, 1);
        for (int n = 0; n < SF_N; n++) s->nola[n] += Z[n].re * s->win[n] * 0.5;
        s->mod_f0 = s->f0;
    }
}

/* push one engine block (BLOCK_SIZE, multiple of SF_HOP); returns the block delayed by SF_LAT */
static void sf_process(SFStage *s, const double *in, double *out, const SFCtl *c) {
    int o = 0;
    int hop_idx = 0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        s->newbuf[s->fill++] = in[i];
        if (s->fill < SF_HOP) continue;
        s->fill = 0;
        memmove(s->hist, s->hist + SF_HOP, sizeof(double) * (SF_N - SF_HOP));
        memcpy(s->hist + SF_N - SF_HOP, s->newbuf, sizeof(double) * SF_HOP);
        sf_frame(s, c);
        if (c->use_gci_sync && c->gci_step > 0.0 && s->voiced && hop_idx == 0) {
            /* gently nudge breath modulation phase toward pitch-mark phase (avoid block-rate clicks) */
            double err = c->gci_phase - s->phase;
            while (err > M_PI) err -= 2.0 * M_PI;
            while (err < -M_PI) err += 2.0 * M_PI;
            s->phase += 0.25 * err;
            if (s->phase < 0.0) s->phase += 2.0 * M_PI;
            if (s->phase >= 2.0 * M_PI) s->phase -= 2.0 * M_PI;
        }
        hop_idx++;
        for (int j = 0; j < SF_HOP; j++) {
            /* pulse-synchronous modulation: aspiration is strongest in the open phase */
            double m = 0.25 + 0.75 * 0.5 * (1.0 + cos(s->phase));
            if (c->use_gci_sync && c->gci_step > 0.0) {
                s->phase += c->gci_step;
                if (s->phase > 2.0 * M_PI) s->phase -= 2.0 * M_PI;
            } else if (s->mod_f0 > 0.0) {
                s->phase += 2.0 * M_PI * s->mod_f0 / SAMPLE_RATE;
                if (s->phase > 2.0 * M_PI) s->phase -= 2.0 * M_PI;
            }
            out[o++] = s->ola[j] + s->nola[j] * m;
        }
        memmove(s->ola, s->ola + SF_HOP, sizeof(double) * (SF_N - SF_HOP));
        memmove(s->nola, s->nola + SF_HOP, sizeof(double) * (SF_N - SF_HOP));
        memset(s->ola + SF_N - SF_HOP, 0, sizeof(double) * SF_HOP);
        memset(s->nola + SF_N - SF_HOP, 0, sizeof(double) * SF_HOP);
    }
    for (; o < BLOCK_SIZE; o++) out[o] = 0.0; /* never happens: BLOCK_SIZE % SF_HOP == 0 */
}

/* ------------------------------------------------------------------ */
/* Pure Minimum-Phase True-Envelope Cepstral Shifter (singing / 0 st)  */
/*                                                                     */
/* Replaces RubberBand R3 in "Off · singing" mode: keeps 100% of the   */
/* singer's real phase, glottal pulses, vibrato, breath, and           */
/* transients intact while shifting the vocal-tract spectral envelope  */
/* directly via minimum-phase real-cepstrum folding.                   */
/*                                                                     */
/* Uses iterative True-Envelope (Imai 1983, 3 iterations) + high-F0    */
/* soprano lifter cap (<= 0.85 * T0 above 180 Hz) so high singing      */
/* notes up to 700 Hz never suffer harmonic valley dip-bias or comb    */
/* artifacts. Runs in a single pass including speaker-anchored         */
/* Peterson & Barney warp, H1*-H2*, glottal tilt, breath, & fricatives.*/
/*                                                                     */
/* Standard mode:    nfft = 2048, hop = 256, Lmax = 128 (37.3 ms DSP)  */
/* Low-latency mode: nfft = 1024, hop = 256, Lmax =  96 (16.0 ms DSP)  */
/* ------------------------------------------------------------------ */
#define CEP_MAX_N 2048
#define CEP_MAX_NB (CEP_MAX_N / 2 + 1)
#define CEP_HOP 256
#define CEP_MAX_LAT (CEP_MAX_N - CEP_HOP)
#define CEP_TE_ITERS 3

typedef struct {
    int n, nb, hop, lat, lmax;
    double ola_scale;
    Cpx tw[CEP_MAX_N / 2];
    int bitrev[CEP_MAX_N];
    double win[CEP_MAX_N];
    double hist[CEP_MAX_N];
    double newbuf[CEP_HOP];
    int fill;
    double ola[CEP_MAX_N], nola[CEP_MAX_N];
    double gs[CEP_MAX_NB];
    double rtab[CEP_MAX_NB], ftab[CEP_MAX_NB];
    double tab_formant, tab_warp, tab_fric, tab_vtl;
    double h12_ema;
    double phase, mod_f0;
    double prev_rms;
    int prev_voiced;
    uint32_t rng;
    double f0, voicing;
    int voiced, fricative;
    long frames, voiced_frames, fric_frames;
    double h1_boost_db;
    int gs_nonzero;
} CepStage;

static void cep_fft(const CepStage *s, Cpx *x, int inverse) {
    const int N = s->n;
    for (int i = 0; i < N; i++) {
        int j = s->bitrev[i];
        if (i < j) {
            Cpx t = x[i];
            x[i] = x[j];
            x[j] = t;
        }
    }
    for (int len = 2; len <= N; len <<= 1) {
        int half = len / 2, step = N / len;
        for (int i = 0; i < N; i += len) {
            for (int j = 0; j < half; j++) {
                Cpx w = s->tw[j * step];
                if (inverse) w.im = -w.im;
                Cpx u = x[i + j], v = x[i + j + half];
                Cpx t = {v.re * w.re - v.im * w.im, v.re * w.im + v.im * w.re};
                x[i + j].re = u.re + t.re;
                x[i + j].im = u.im + t.im;
                x[i + j + half].re = u.re - t.re;
                x[i + j + half].im = u.im - t.im;
            }
        }
    }
    if (inverse) {
        double inv = 1.0 / N;
        for (int i = 0; i < N; i++) {
            x[i].re *= inv;
            x[i].im *= inv;
        }
    }
}

static inline double cep_interp_bin(const double *a, int nb, double pos) {
    if (pos <= 0.0) return a[0];
    if (pos >= nb - 1) return a[nb - 1];
    int i = (int)pos;
    double t = pos - i;
    return a[i] + t * (a[i + 1] - a[i]);
}

static inline double cep_rand(CepStage *s) {
    s->rng ^= s->rng << 13;
    s->rng ^= s->rng >> 17;
    s->rng ^= s->rng << 5;
    return (s->rng >> 8) * (1.0 / 16777216.0);
}

static void cep_init(CepStage *s, int low_latency) {
    memset(s, 0, sizeof(*s));
    s->n = low_latency ? 1024 : 2048;
    s->nb = s->n / 2 + 1;
    s->hop = CEP_HOP;
    s->lat = s->n - s->hop;
    s->lmax = low_latency ? 96 : 128;
    s->ola_scale = (double)s->hop / (0.5 * s->n);
    for (int k = 0; k < s->n / 2; k++) {
        s->tw[k].re = cos(-2.0 * M_PI * k / s->n);
        s->tw[k].im = sin(-2.0 * M_PI * k / s->n);
    }
    int bits = 0;
    while ((1 << bits) < s->n) bits++;
    for (int i = 0; i < s->n; i++) {
        int r = 0;
        for (int b = 0; b < bits; b++)
            if (i & (1 << b)) r |= 1 << (bits - 1 - b);
        s->bitrev[i] = r;
    }
    for (int n = 0; n < s->n; n++)
        s->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / s->n));
    s->rng = 0x9E3779B9u;
    s->h12_ema = 10.0;
    s->tab_formant = s->tab_warp = s->tab_fric = s->tab_vtl = -1.0;
    for (int k = 0; k < s->nb; k++) s->rtab[k] = s->ftab[k] = k;
}

static void cep_reset(CepStage *s) {
    memset(s->hist, 0, sizeof(s->hist));
    memset(s->newbuf, 0, sizeof(s->newbuf));
    memset(s->ola, 0, sizeof(s->ola));
    memset(s->nola, 0, sizeof(s->nola));
    memset(s->gs, 0, sizeof(s->gs));
    s->fill = 0;
    s->prev_rms = 0.0;
    s->prev_voiced = 0;
    s->gs_nonzero = 0;
    s->phase = 0.0;
    s->mod_f0 = 0.0;
    s->h1_boost_db = 0.0;
}

static void cep_tables(CepStage *s, const SFCtl *c) {
    double vtl = clampd(c->vtl_scale > 0.0 ? c->vtl_scale : 1.0, 0.82, 1.22);
    if (fabs(c->formant - s->tab_formant) < 1e-4 && fabs(c->warp - s->tab_warp) < 1e-4 &&
        fabs(c->fric - s->tab_fric) < 1e-4 && fabs(vtl - s->tab_vtl) < 5e-3)
        return;
    const double Fu = c->formant;
    const int N = s->n, NB = s->nb;
    for (int k = 0; k < NB; k++) {
        double f = (double)k * SAMPLE_RATE / N;
        /* full speaker-anchored Peterson & Barney warp (no RubberBand underneath) */
        double f_ref = f / vtl;
        double w;
        if (Fu >= 1.0) {
            double shape = (pb_ratio(f_ref) - 1.0) / (PB_MEAN - 1.0);
            w = 1.0 + (Fu - 1.0) * (1.0 + c->warp * (shape - 1.0));
        } else {
            double shape_log = log(pb_ratio(f_ref)) / log(PB_MEAN);
            w = exp(log(Fu) * (1.0 + c->warp * (shape_log - 1.0)));
        }
        /* taper smoothly back to 1.0 across 6.5-8.5 kHz to keep studio air natural & avoid Nyquist clamp */
        double r = 1.0 + (w - 1.0) * (1.0 - smoothstep(6500.0, 8500.0, f));
        s->rtab[k] = (f / r) * N / SAMPLE_RATE;
        double sr = 1.0 + (c->fric - 1.0) * smoothstep(1500.0, 2500.0, f);
        s->ftab[k] = (f / sr) * N / SAMPLE_RATE;
    }
    s->tab_formant = c->formant;
    s->tab_warp = c->warp;
    s->tab_fric = c->fric;
    s->tab_vtl = vtl;
}

static void cep_frame(CepStage *s, const SFCtl *c) {
    static Cpx X[CEP_MAX_N], C[CEP_MAX_N], Z[CEP_MAX_N];
    static double logm[CEP_MAX_NB], env[CEP_MAX_NB], A[CEP_MAX_NB], G[CEP_MAX_NB];
    static double cep[CEP_MAX_N], lw[CEP_MAX_N];
    const int N = s->n, NB = s->nb;
    double e = 0.0;
    for (int n = 0; n < N; n++) {
        X[n].re = s->hist[n] * s->win[n];
        X[n].im = 0.0;
        e += s->hist[n] * s->hist[n];
    }
    double rms = sqrt(e / N);
    cep_fft(s, X, 0);

    const int need_shift = (fabs(c->formant - 1.0) > 1e-3) || (c->light > 1e-4) ||
                           (c->breath > 1e-4) || (fabs(c->fric - 1.0) > 1e-3);
    if (!need_shift && !s->gs_nonzero && !c->track_voicing) {
        /* exact bit-transparent identity path when flat */
        s->frames++;
        s->voiced = 0;
        s->fricative = 0;
        s->f0 = 0.0;
        s->h1_boost_db = 0.0;
        s->prev_voiced = 0;
        s->prev_rms = rms;
        cep_fft(s, X, 1);
        for (int n = 0; n < N; n++) s->ola[n] += X[n].re * s->win[n] * s->ola_scale;
        return;
    }

    double e_tot = 1e-20, e_hf = 0.0;
    for (int k = 0; k < NB; k++) {
        double p = X[k].re * X[k].re + X[k].im * X[k].im;
        logm[k] = 0.5 * log(p + 1e-18);
        e_tot += p;
        if (k * (double)SAMPLE_RATE / N > 3000.0) e_hf += p;
    }
    for (int k = 0; k < N; k++) {
        C[k].re = logm[k <= N / 2 ? k : N - k];
        C[k].im = 0.0;
    }
    cep_fft(s, C, 1);
    for (int n = 0; n < N; n++) cep[n] = C[n].re;

    /* cepstral pitch + voicing (for H1*-H2*, breath, and fricative detection) */
    const int qlo = SAMPLE_RATE / 700, qhi = SAMPLE_RATE / 75;
    int qb = qlo;
    for (int q = qlo + 1; q <= qhi; q++)
        if (cep[q] > cep[qb]) qb = q;
    /* prefer true fundamental over 2*T0 subharmonic peak on high singing notes */
    while (qb / 2 >= qlo && cep[qb / 2] >= 0.70 * cep[qb]) qb /= 2;
    double vpk = cep[qb];
    double qf = qb;
    if (qb > qlo && qb < qhi) {
        double a = cep[qb - 1], b = cep[qb], cc = cep[qb + 1], den = a - 2 * b + cc;
        if (fabs(den) > 1e-12) qf = qb + clampd(0.5 * (a - cc) / den, -0.5, 0.5);
    }
    int active = rms > 0.0005;
    int v_active = rms > c->min_rms;
    s->voiced = v_active && vpk > SF_VTHR;
    s->voicing = vpk;
    s->f0 = s->voiced ? SAMPLE_RATE / qf : 0.0;
    /* classify fricatives over `active` (matching formant-shift guard) so quiet /s/ tails are not warped */
    s->fricative = active && vpk <= SF_VTHR && (e_hf / e_tot) > 0.45;
    s->frames++;
    if (s->voiced) s->voiced_frames++;
    if (s->fricative) s->fric_frames++;

    /* lifter width: sharp fixed Lmax (128 @ 2048, 96 @ 1024), smoothly capped below T0 above 180 Hz */
    int L = s->lmax;
    if (active) {
        const int hlo = SAMPLE_RATE / 700, hhi = SAMPLE_RATE / 180;
        int hb = hlo;
        for (int q = hlo + 1; q <= hhi; q++)
            if (cep[q] > cep[hb]) hb = q;
        while (hb / 2 >= hlo && cep[hb / 2] >= 0.70 * cep[hb]) hb /= 2;
        if (cep[hb] > 0.09) {
            int cap = (int)(0.85 * hb);
            if (cap < 44) cap = 44;
            if (cap < L) L = cap;
        }
    }
    double l_cut = 0.75 * L;
    double l_span = fmax((double)L - l_cut, 1e-6);
    for (int n = 0; n < N; n++) {
        int q = n <= N / 2 ? n : N - n;
        double w = 0.0;
        if (q < l_cut) w = 1.0;
        else if (q < L) w = 0.5 + 0.5 * cos(M_PI * (q - l_cut) / l_span);
        lw[n] = w;
        C[n].re = cep[n] * w;
        C[n].im = 0.0;
    }
    cep_fft(s, C, 0);
    for (int k = 0; k < NB; k++) env[k] = C[k].re;

    /* iterative True-Envelope (Imai 1983): tracks harmonic peaks, eliminates high-F0 dip bias */
    if (active && need_shift) {
        for (int k = 0; k < NB; k++) A[k] = logm[k];
        for (int it = 0; it < CEP_TE_ITERS; it++) {
            for (int k = 0; k < NB; k++) A[k] = fmax(A[k], env[k]);
            for (int k = 0; k < N; k++) {
                C[k].re = A[k <= N / 2 ? k : N - k];
                C[k].im = 0.0;
            }
            cep_fft(s, C, 1);
            for (int n = 0; n < N; n++) {
                C[n].re *= lw[n];
                C[n].im = 0.0;
            }
            cep_fft(s, C, 0);
            for (int k = 0; k < NB; k++) env[k] = C[k].re;
        }
    }

    /* ---- gains (log domain, nepers) ---- */
    memset(G, 0, sizeof(double) * NB);
    cep_tables(s, c);
    if (c->light <= 0.0 || !s->voiced) s->h1_boost_db = 0.0;
    if (active) {
        if (s->fricative) {
            if (fabs(c->fric - 1.0) > 0.0005)
                for (int k = 1; k < NB; k++) G[k] += cep_interp_bin(env, NB, s->ftab[k]) - env[k];
        } else if (fabs(c->formant - 1.0) > 1e-3) {
            for (int k = 1; k < NB; k++) G[k] += cep_interp_bin(env, NB, s->rtab[k]) - env[k];
        }
    }
    if (s->voiced && c->light > 0.0) {
        double bf = s->f0 * N / SAMPLE_RATE;
        double delta_db = 0.0;
        if (c->adapt_light) {
            double f1_out = c->f1 * c->formant;
            double b1_out = c->b1 * c->formant;
            double f2_out = c->f2 * c->formant;
            double b2_out = c->b2 * c->formant;
            if (s->voicing > 0.10 && rms > 1.5 * c->min_rms && f1_out > 2.0 * s->f0 && b1_out > 0.0) {
                double h1 = -1e9, h2 = -1e9;
                int h1_lo = (int)(bf * 0.8), h1_hi = (int)(bf * 1.2) + 1;
                int h2_lo = (int)(bf * 1.8), h2_hi = (int)(bf * 2.2) + 1;
                if (h1_lo < 1) h1_lo = 1;
                if (h2_lo <= h1_hi) h2_lo = h1_hi + 1;
                for (int k = h1_lo; k <= h1_hi && k < NB; k++) h1 = fmax(h1, logm[k]);
                for (int k = h2_lo; k <= h2_hi && k < NB; k++) h2 = fmax(h2, logm[k]);
                if (h1 > -1e8 && h2 > -1e8) {
                    double h12_raw = 8.6859 * (h1 - h2);
                    double corr = (formant_resp_db(s->f0, f1_out, b1_out) + formant_resp_db(s->f0, f2_out, b2_out)) -
                                  (formant_resp_db(2.0 * s->f0, f1_out, b1_out) +
                                   formant_resp_db(2.0 * s->f0, f2_out, b2_out));
                    double h12_star = h12_raw - corr;
                    if (isfinite(h12_star) && h12_star > -30.0 && h12_star < 40.0)
                        s->h12_ema += 0.002 * (h12_star - s->h12_ema);
                }
            }
            if (c->voice_mode == MODE_MASC)
                delta_db = -clampd(s->h12_ema - c->h1_target, 0.0, 6.0) * c->light;
            else
                delta_db = clampd(c->h1_target - s->h12_ema, 0.0, 6.0) * c->light;
        } else {
            delta_db = (c->voice_mode == MODE_MASC ? -6.0 : 6.0) * c->light;
        }
        s->h1_boost_db = delta_db;
        if (fabs(delta_db) > 0.05)
            for (int k = 1; k < NB; k++) {
                double z = log2(((double)k / bf)) / 0.30;
                if (fabs(z) < 4.0) G[k] += delta_db / 8.6859 * exp(-0.5 * z * z);
            }
        if (fabs(c->tilt_db_oct) > 0.01) {
            for (int k = 1; k < NB; k++) {
                double f = (double)k * SAMPLE_RATE / N;
                double oct = clampd(log2(f / 700.0), -1.6, 2.6);
                double env_w = smoothstep(120.0, 260.0, f) * (1.0 - smoothstep(4200.0, 6200.0, f));
                G[k] += (c->tilt_db_oct * oct * env_w) / 8.6859;
            }
        }
    }

    const double gmax = 22.0 / 8.6859;
    int onset = (s->voiced != s->prev_voiced) || (s->prev_rms > 1e-5 && rms > 2.0 * s->prev_rms);
    double g_alpha = onset ? 0.90 : 0.65;
    s->prev_voiced = s->voiced;
    s->prev_rms = rms;
    double max_gs = 0.0;
    for (int k = 0; k < NB; k++) {
        double g = clampd(G[k], -gmax, gmax);
        s->gs[k] = (1.0 - g_alpha) * s->gs[k] + g_alpha * g;
        if (fabs(s->gs[k]) > max_gs) max_gs = fabs(s->gs[k]);
    }
    s->gs_nonzero = (max_gs > 1e-5);

    /* ---- apply minimum-phase filter via real-cepstrum folding ---- */
    static double X_hf_pow[CEP_MAX_NB];
    if (s->gs_nonzero) {
        for (int k = 0; k < N; k++) {
            C[k].re = s->gs[k <= N / 2 ? k : N - k];
            C[k].im = 0.0;
        }
        cep_fft(s, C, 1);
        for (int n = 1; n < N / 2; n++) {
            C[n].re *= 2.0;
            C[n].im = 0.0;
        }
        for (int n = N / 2 + 1; n < N; n++) {
            C[n].re = 0.0;
            C[n].im = 0.0;
        }
        C[0].im = 0.0;
        C[N / 2].im = 0.0;
        cep_fft(s, C, 0);
        for (int k = 0; k < NB; k++) {
            double mag = exp(C[k].re);
            double gr = mag * cos(C[k].im), gi = mag * sin(C[k].im);
            double xr = X[k].re, xi = X[k].im;
            X[k].re = xr * gr - xi * gi;
            X[k].im = xr * gi + xi * gr;
            X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
        }
    } else {
        for (int k = 0; k < NB; k++) X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
    }
    for (int k = 1; k < N / 2; k++) {
        X[N - k].re = X[k].re;
        X[N - k].im = -X[k].im;
    }
    cep_fft(s, X, 1);
    for (int n = 0; n < N; n++) s->ola[n] += X[n].re * s->win[n] * s->ola_scale;

    /* ---- aspiration noise (voiced frames only) ---- */
    double vamt = s->voiced ? clampd((s->voicing - SF_VTHR) / SF_VTHR, 0.0, 1.0) : 0.0;
    if (c->breath > 0.0 && vamt > 0.0) {
        double e_voice = 0.0, e_shape = 0.0;
        static double shp[CEP_MAX_NB];
        for (int k = 1; k < NB; k++) {
            double f = (double)k * SAMPLE_RATE / N;
            double hp = smoothstep(1800.0, 3500.0, f) * (1.0 - smoothstep(13000.0, 18000.0, f));
            shp[k] = hp > 0.0 ? exp(env[k] + s->gs[k]) * hp : 0.0;
            if (f >= 2000.0 && f <= 8000.0) {
                e_voice += X_hf_pow[k];
                e_shape += shp[k] * shp[k];
            }
        }
        double ratio_db = -20.0 + 20.0 * c->breath;
        double scale = e_shape > 1e-30 ? sqrt(e_voice * pow(10.0, ratio_db / 10.0) / e_shape) * (0.5 + 0.5 * vamt) : 0.0;
        Z[0].re = Z[0].im = 0.0;
        for (int k = 1; k < NB; k++) {
            double mag = shp[k] * scale;
            double ph = 2.0 * M_PI * cep_rand(s);
            Z[k].re = mag * cos(ph);
            Z[k].im = mag * sin(ph);
        }
        Z[N / 2].re = shp[N / 2] * scale;
        Z[N / 2].im = 0.0;
        for (int k = 1; k < N / 2; k++) {
            Z[N - k].re = Z[k].re;
            Z[N - k].im = -Z[k].im;
        }
        cep_fft(s, Z, 1);
        for (int n = 0; n < N; n++) s->nola[n] += Z[n].re * s->win[n] * s->ola_scale;
        s->mod_f0 = s->f0;
    }
}

static void cep_process(CepStage *s, const double *in, double *out, const SFCtl *c) {
    int o = 0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        s->newbuf[s->fill++] = in[i];
        if (s->fill < s->hop) continue;
        s->fill = 0;
        memmove(s->hist, s->hist + s->hop, sizeof(double) * (s->n - s->hop));
        memcpy(s->hist + s->n - s->hop, s->newbuf, sizeof(double) * s->hop);
        cep_frame(s, c);
        for (int j = 0; j < s->hop; j++) {
            double m = 0.25 + 0.75 * 0.5 * (1.0 + cos(s->phase));
            if (s->mod_f0 > 0.0) {
                s->phase += 2.0 * M_PI * s->mod_f0 / SAMPLE_RATE;
                if (s->phase > 2.0 * M_PI) s->phase -= 2.0 * M_PI;
            }
            out[o++] = s->ola[j] + s->nola[j] * m;
        }
        memmove(s->ola, s->ola + s->hop, sizeof(double) * (s->n - s->hop));
        memmove(s->nola, s->nola + s->hop, sizeof(double) * (s->n - s->hop));
        memset(s->ola + s->n - s->hop, 0, sizeof(double) * s->hop);
        memset(s->nola + s->n - s->hop, 0, sizeof(double) * s->hop);
    }
    for (; o < BLOCK_SIZE; o++) out[o] = 0.0;
}

/* ------------------------------------------------------------------ */
/* PSOLA speech engine: causal "change gender" (Praat-style)           */
/*                                                                     */
/* Phase vocoders smear the phase relations inside each glottal pulse, */
/* which is the main source of the "processed" sound on speech. Here   */
/* the voice is cut into two-period grains centred on its glottal      */
/* pulses and re-spaced at the new pitch period (TD-PSOLA). The        */
/* formant shift is done inside every grain by reading it F times      */
/* faster (the per-grain equivalent of Praat's resample + PSOLA).      */
/*                                                                     */
/*  pitch:  normalised cross-correlation candidates every 5 ms on a    */
/*          12 kHz copy + Viterbi path (Boersma 1993 costs) decided    */
/*          with a fixed lag (5 frames, 2 in low-latency mode)         */
/*  marks:  pitch-synchronous, kept at the same position in the cycle  */
/*          by cross-correlation with the previous grain; unvoiced:    */
/*          jittered 4 ms grid                                         */
/*  grains: Hann, half-length max(Tin/F, Tout), cubic interpolation,   */
/*          fractional synthesis positions, constant-overlap gain      */
/* ------------------------------------------------------------------ */
#define PS_RING 65536
#define PS_MASK (PS_RING - 1)
#define PS_DRING 8192
#define PS_DMASK (PS_DRING - 1)
#define PS_DEC 4
#define PS_HOP 60     /* 5 ms at 12 kHz */
#define PS_HOP48 (PS_HOP * PS_DEC)
#define PS_W 160      /* correlation window: one period of the lowest pitch */
#define PS_MINLAG 24  /* 500 Hz */
#define PS_MAXLAG 160 /* 75 Hz */
#define PS_NC 8       /* candidates per frame; index 0 = unvoiced */
#define PS_HIST 64
#define PS_FRING 512
#define PS_MARKS 4096
#define PS_UV_T 192.0 /* unvoiced grain spacing (4 ms) */
#define PS_AA_DELAY 12
#define PS_COFF ((PS_W + 90) / 2) /* frame time: centre of window + a typical lag (measured vs Praat) */
#define PS_TMAX (SAMPLE_RATE / 75.0)
/* path costs as in Praat's pitch analysis (Boersma 1993) */
#define PS_VTHR 0.55 /* Praat uses 0.45 with 3-period windows; 0.55 tuned for 1-period windows */
#define PS_SIL 0.03
#define PS_OCT 0.01
#define PS_OJC 0.35
#define PS_VUC 0.14
#define PS_TSC 2.0 /* time-step correction: 0.01 s / 0.005 s */

typedef struct {
    double pos;
    float T, f0;
    uint8_t voiced;
} PsMark;

static FILE *g_f0dump; /* offline diagnostics: committed pitch track */

typedef struct {
    float x[PS_RING];
    int64_t n_in;
    Biquad aa1, aa2;
    int ph;
    float d[PS_DRING];
    int64_t n_d;
    int64_t n_fr;
    double delta[PS_NC];
    struct {
        int nc;
        float f[PS_NC];
        float rf[PS_NC];
        int8_t bp[PS_NC];
    } hist[PS_HIST];
    int lag;
    float f0c[PS_FRING];
    float rfc[PS_FRING];
    float rmsc[PS_HIST];
    int64_t n_com;
    double gpeak;
    PsMark m[PS_MARKS];
    int64_t m_n, mj;
    int prev_voiced, started;
    double next_t;
    uint32_t rng;
    double ts, last_L, first_pos;
    float y[PS_RING];
    int64_t n_emit;
    int lat;
    unsigned underflows;
    double contour_sm;
    float last_f0, last_rf, last_rms;
    int voiced_streak;
    double last_gci_t, last_Tout;
    long voiced_frames, frames;
} Psola;

/* 8-tap Blackman-windowed sinc interpolation tables (centered at tap index 3 -> i-3..i+4)
 * Tier 0: cutoff 1.0    (full BW for F <= 1.05)
 * Tier 1: cutoff 1/1.22 (anti-aliased for 1.05 < F <= 1.22)
 * Tier 2: cutoff 1/1.30 (anti-aliased for 1.22 < F <= 1.30)
 * Tier 3: cutoff 1/1.55 (anti-aliased for F > 1.30, up to manual 1.50x) */
#define SINC_PHASES 1024
#define SINC_TAPS 8
static float g_sinc_tab[4][SINC_PHASES][SINC_TAPS];
static int g_sinc_ready = 0;

static void init_sinc_table(void) {
    if (g_sinc_ready) return;
    const double divs[4] = {1.0, 1.22, 1.30, 1.55};
    const double half = 3.0; /* tap k=3 aligns with x[i] when ps_interp uses base=-3 */
    for (int t = 0; t < 4; t++) {
        double fc = 1.0 / divs[t];
        for (int ph = 0; ph < SINC_PHASES; ph++) {
            double frac = (double)ph / SINC_PHASES;
            double sum = 0.0;
            for (int k = 0; k < SINC_TAPS; k++) {
                double x = (double)k - half - frac;
                double sc = fabs(x) < 1e-8 ? fc : sin(M_PI * fc * x) / (M_PI * x);
                double u = 0.5 + x / SINC_TAPS;
                double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                                  : 0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u);
                double v = sc * w;
                g_sinc_tab[t][ph][k] = (float)v;
                sum += v;
            }
            if (fabs(sum) > 1e-9)
                for (int k = 0; k < SINC_TAPS; k++) g_sinc_tab[t][ph][k] = (float)(g_sinc_tab[t][ph][k] / sum);
        }
    }
    g_sinc_ready = 1;
}

typedef struct {
    double formant;    /* uniform formant ratio */
    double st;         /* base pitch shift in semitones */
    double intonation; /* contour expansion factor (1 = off) */
    double est_log2;   /* speaker's average pitch (log2 Hz) */
    double iw;         /* intonation weight 0..1 */
    int inton_on;
    int voice_mode;
} PsCtl;

static inline double ps_center(int64_t k) {
    return (double)PS_DEC * (double)(k * PS_HOP + PS_COFF) + PS_DEC - 1 + PS_AA_DELAY;
}

static void ps_init(Psola *s, int low_latency) {
    memset(s, 0, sizeof(*s));
    init_sinc_table();
    bq_lowpass_sr(&s->aa1, 2200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&s->aa2, 2200.0, 1.3066, SAMPLE_RATE);
    s->lag = low_latency ? 2 : 5;
    s->gpeak = 1e-4;
    s->rng = 0x2545F491u;
    /* worst case (75 Hz voice): frame look-ahead + decision lag + last mark + grain reach */
    double frame_la = PS_DEC * (PS_W + PS_MAXLAG + 2 - PS_COFF) + PS_DEC - 1 + PS_AA_DELAY;
    s->lat = (int)(frame_la + PS_HOP48 + s->lag * PS_HOP48 + 1.7 * PS_TMAX + 96.0);
}

static inline float ps_x(const Psola *s, int64_t i) { return i < 0 ? 0.0f : s->x[i & PS_MASK]; }

static inline double ps_interp(const Psola *s, double t, int tier) {
    int64_t i = (int64_t)floor(t);
    double f = t - (double)i;
    int ph = (int)(f * SINC_PHASES);
    if (ph >= SINC_PHASES) ph = SINC_PHASES - 1;
    const float *c = g_sinc_tab[tier][ph];
    double acc = 0.0;
    const int base = -3;
    for (int k = 0; k < SINC_TAPS; k++) acc += (double)c[k] * ps_x(s, i + base + k);
    return acc;
}

static void ps_push(Psola *s, const float *in, int n) {
    for (int i = 0; i < n; i++) {
        s->x[s->n_in & PS_MASK] = in[i];
        s->n_in++;
        double y = bq_run(&s->aa2, bq_run(&s->aa1, in[i]));
        if (++s->ph >= PS_DEC) {
            s->ph = 0;
            s->d[s->n_d & PS_DMASK] = (float)y;
            s->n_d++;
        }
    }
}

/* one analysis frame: candidates + Viterbi step + fixed-lag decision */
static void ps_frame(Psola *s) {
    const int64_t k = s->n_fr;
    const int N = PS_W + PS_MAXLAG + 2;
    double xs[PS_W + PS_MAXLAG + 2];
    double lpk = 0.0;
    for (int j = 0; j < N; j++) {
        xs[j] = s->d[(k * PS_HOP + j) & PS_DMASK];
        if (fabs(xs[j]) > lpk) lpk = fabs(xs[j]);
    }
    s->gpeak = fmax(fmax(lpk, s->gpeak * 0.99913), 1e-5); /* ~4 s half-life peak hold */

    float cf[PS_NC], crf[PS_NC];
    double cs[PS_NC];
    int nc = 1;
    cf[0] = 0.0f;
    crf[0] = 0.0f;
    cs[0] = PS_VTHR + fmax(0.0, 2.0 - (lpk / s->gpeak) / (PS_SIL / (1.0 + PS_VTHR)));

    double e0 = 0.0;
    for (int j = 0; j < PS_W; j++) e0 += xs[j] * xs[j];
    if (e0 > 1e-12) {
        double r[PS_MAXLAG + 2];
        double et = 0.0;
        const int t0 = PS_MINLAG - 1;
        for (int j = 0; j < PS_W; j++) et += xs[j + t0] * xs[j + t0];
        for (int tau = t0; tau <= PS_MAXLAG + 1; tau++) {
            if (tau > t0) et += xs[tau - 1 + PS_W] * xs[tau - 1 + PS_W] - xs[tau - 1] * xs[tau - 1];
            double acc = 0.0;
            for (int j = 0; j < PS_W; j++) acc += xs[j] * xs[j + tau];
            r[tau] = acc / sqrt(e0 * fmax(et, 1e-20));
        }
        for (int tau = PS_MINLAG; tau <= PS_MAXLAG; tau++) {
            if (!(r[tau] > 0.2 && r[tau] >= r[tau - 1] && r[tau] > r[tau + 1])) continue;
            double a = r[tau - 1], b = r[tau], c = r[tau + 1], den = a - 2.0 * b + c;
            double sh = fabs(den) > 1e-12 ? clampd(0.5 * (a - c) / den, -0.5, 0.5) : 0.0;
            double rf = fmin(b - 0.25 * (a - c) * sh, 1.0);
            double f = (double)SAMPLE_RATE / PS_DEC / (tau + sh);
            double str = rf + PS_OCT * log2(f / 75.0);
            /* keep the strongest PS_NC-1 voiced candidates */
            int pos = nc;
            if (nc == PS_NC) {
                int worst = 1;
                for (int q = 2; q < nc; q++)
                    if (cs[q] < cs[worst]) worst = q;
                if (str <= cs[worst]) continue;
                pos = worst;
            } else {
                nc++;
            }
            cf[pos] = (float)f;
            crf[pos] = (float)rf;
            cs[pos] = str;
        }
    }

    /* Viterbi step (maximise strengths minus transition costs) */
    double nd[PS_NC];
    int8_t bp[PS_NC];
    const int hp = (int)((k - 1) % PS_HIST);
    for (int j = 0; j < nc; j++) {
        double best = -1e300;
        int bi = 0;
        if (k == 0) {
            best = 0.0;
        } else {
            const int pnc = s->hist[hp].nc;
            for (int i = 0; i < pnc; i++) {
                float fi = s->hist[hp].f[i];
                double tr;
                if (fi > 0.0f && cf[j] > 0.0f) tr = PS_OJC * fabs(log2((double)fi / cf[j]));
                else if (fi > 0.0f || cf[j] > 0.0f) tr = PS_VUC;
                else tr = 0.0;
                double v = s->delta[i] - PS_TSC * tr;
                if (v > best) {
                    best = v;
                    bi = i;
                }
            }
        }
        nd[j] = best + cs[j];
        bp[j] = (int8_t)bi;
    }
    double mx = nd[0];
    int am = 0;
    for (int j = 1; j < nc; j++)
        if (nd[j] > mx) {
            mx = nd[j];
            am = j;
        }
    for (int j = 0; j < nc; j++) s->delta[j] = nd[j] - mx;
    const int h = (int)(k % PS_HIST);
    s->hist[h].nc = nc;
    for (int j = 0; j < nc; j++) {
        s->hist[h].f[j] = cf[j];
        s->hist[h].rf[j] = crf[j];
        s->hist[h].bp[j] = bp[j];
    }
    s->rmsc[h] = (float)sqrt(e0 / PS_W);
    s->n_fr++;
    if (k >= s->lag) {
        int j = am;
        for (int64_t q = k; q > k - s->lag; q--) j = s->hist[q % PS_HIST].bp[j];
        int ch = (int)((k - s->lag) % PS_HIST);
        float f = s->hist[ch].f[j];
        float rf = s->hist[ch].rf[j];
        float rms = s->rmsc[ch];
        s->f0c[(k - s->lag) % PS_FRING] = f;
        s->rfc[(k - s->lag) % PS_FRING] = rf;
        s->n_com = k - s->lag + 1;
        s->last_f0 = f;
        s->last_rf = rf;
        s->last_rms = rms;
        if (f > 0.0f) s->voiced_streak++;
        else s->voiced_streak = 0;
        s->frames++;
        if (f > 0.0f) s->voiced_frames++;
        if (g_f0dump) fprintf(g_f0dump, "%.5f %.2f\n", ps_center(k - s->lag) / SAMPLE_RATE, f);
    }
}

static float ps_f0_at(const Psola *s, double t) {
    if (s->n_com <= 0) return 0.0f;
    int64_t k = (int64_t)floor((t - ps_center(0)) / PS_HOP48 + 0.5);
    if (k > s->n_com - 1) k = s->n_com - 1;
    if (k < s->n_com - PS_FRING + 1) k = s->n_com - PS_FRING + 1;
    if (k < 0) k = 0;
    return s->f0c[k % PS_FRING];
}

static void ps_add_mark(Psola *s, double pos, double T, float f0, int voiced) {
    PsMark *mk = &s->m[s->m_n % PS_MARKS];
    mk->pos = pos;
    mk->T = (float)T;
    mk->f0 = f0;
    mk->voiced = (uint8_t)voiced;
    if (!s->started) {
        s->started = 1;
        s->ts = pos;
        s->mj = s->m_n;
        s->first_pos = pos;
    }
    s->m_n++;
}

static void ps_marks(Psola *s) {
    if (s->n_com <= 0) return;
    const double known = ps_center(s->n_com - 1) + PS_HOP48 / 2;
    if (s->m_n == 0 && !s->prev_voiced && s->next_t == 0.0) s->next_t = ps_center(0);
    for (int guard = 0; guard < 4096; guard++) {
        if (s->prev_voiced) {
            const PsMark *lm = &s->m[(s->m_n - 1) % PS_MARKS];
            double tp = lm->pos + lm->T;
            if (tp > known) break;
            float f = ps_f0_at(s, tp);
            if (f <= 0.0f) {
                s->prev_voiced = 0;
                s->next_t = tp;
                continue;
            }
            double T = SAMPLE_RATE / (double)f;
            int L = (int)T, R = (int)(0.2 * T) + 1;
            int64_t pr = (int64_t)llround(lm->pos), c0 = (int64_t)llround(lm->pos + T);
            if (c0 + R + L + 2 >= s->n_in) break;
            /* same position in the glottal cycle as the previous mark (+ optional soft GCI pull) */
            double rn = 0.0;
            for (int j = -L; j < L; j++) {
                double xv = (double)ps_x(s, pr + j);
                rn += xv * xv;
            }
            double best = -2.0;
            int64_t bc = c0;
            for (int pass = 0; pass < 2; pass++) {
                int64_t lo = pass ? bc - 1 : c0 - R, hi = pass ? bc + 1 : c0 + R, step = pass ? 1 : 2;
                for (int64_t c = lo; c <= hi; c += step) {
                    double acc = 0.0, cn = 0.0;
                    for (int j = -L; j < L; j++) {
                        double v = ps_x(s, c + j);
                        acc += v * ps_x(s, pr + j);
                        cn += v * v;
                    }
                    double cc = acc / sqrt(rn * cn + 1e-20);
                    if (cc > best) {
                        best = cc;
                        bc = c;
                    }
                }
            }
            double pos = fmax((double)bc, lm->pos + 0.6 * T);
            ps_add_mark(s, pos, T, f, 1);
        } else {
            double t = s->next_t;
            if (t > known) break;
            float f = ps_f0_at(s, t);
            if (f > 0.0f) {
                double T = SAMPLE_RATE / (double)f;
                int64_t a = (int64_t)llround(t), b = a + (int64_t)T;
                if (b + 2 >= s->n_in) break;
                int64_t bi = a;
                double bv = -1.0;
                for (int64_t i = a; i < b; i++) {
                    double v = fabs(ps_x(s, i));
                    if (v > bv) {
                        bv = v;
                        bi = i;
                    }
                }
                ps_add_mark(s, (double)bi, T, f, 1);
                s->prev_voiced = 1;
            } else {
                ps_add_mark(s, t, PS_UV_T, 0.0f, 0);
                s->rng ^= s->rng << 13;
                s->rng ^= s->rng >> 17;
                s->rng ^= s->rng << 5;
                s->next_t = t + PS_UV_T * (0.75 + 0.5 * ((s->rng >> 8) * (1.0 / 16777216.0)));
            }
        }
    }
}

static void ps_synth(Psola *s, const PsCtl *c) {
    if (!s->started) return;
    const double F = clampd(c->formant, 0.5, 2.0);
    for (int guard = 0; guard < 4096; guard++) {
        if (s->mj < s->m_n - PS_MARKS + 1) s->mj = s->m_n - PS_MARKS + 1;
        while (s->mj + 1 < s->m_n &&
               fabs(s->m[(s->mj + 1) % PS_MARKS].pos - s->ts) <= fabs(s->m[s->mj % PS_MARKS].pos - s->ts))
            s->mj++;
        const PsMark *mk = &s->m[s->mj % PS_MARKS];
        /* nearest mark must be certain: either a later mark exists or ts is well inside this one */
        if (s->mj + 1 >= s->m_n && s->ts > mk->pos + 0.3 * mk->T) break;
        double rho = 1.0, F_eff = F;
        if (mk->voiced) {
            double cst = 0.0;
            if (c->inton_on && mk->f0 > 0.0f) {
                double dev = clampd(12.0 * (log2((double)mk->f0) - c->est_log2), -8.0, 8.0);
                double kk = c->intonation - 1.0;
                if (c->voice_mode == MODE_MASC && c->intonation < 1.0)
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.5 * kk * dev), -4.0, 4.0);
                else
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.3 * kk * dev), -4.0, 4.0);
                /* Gentle feminine anti-fry cushion: softly lift phrase-final creaky drops */
                if (c->voice_mode == MODE_FEM && dev < -3.5)
                    cst += c->iw * clampd((-3.5 - dev) * 0.20, 0.0, 1.0);
            }
            s->contour_sm += 0.35 * (cst - s->contour_sm);
            rho = pow(2.0, (c->st + s->contour_sm) / 12.0);
            s->last_gci_t = s->ts;
            s->last_Tout = mk->T / rho;
        } else {
            s->contour_sm *= 0.9;
        }
        const double Tin = mk->T, Tout = Tin / rho;
        const double max_fl = 1.7 * PS_TMAX + 92.0; /* keep grain reach inside ps_init look-ahead budget */
        const double L = fmin(fmax(Tin / F_eff, Tout), max_fl / F_eff);
        if (mk->pos + F_eff * L + 5.0 >= (double)s->n_in) break;
        /* Interpolated TD-PSOLA when shifting up (rho > 1.02): blend adjacent voiced grains
         * to break up identical-pulse repetition buzziness (0 ms extra latency; +0.038..+0.060 UTMOS). */
        const PsMark *mk2 = NULL;
        double blend = 0.0;
        if (mk->voiced && rho > 1.02) {
            int64_t nb = (s->ts >= mk->pos) ? (s->mj + 1) : (s->mj - 1);
            if (nb >= 0 && nb < s->m_n && nb >= s->m_n - PS_MARKS + 1) {
                const PsMark *cand = &s->m[nb % PS_MARKS];
                double span = fabs(cand->pos - mk->pos);
                if (cand->voiced && span > 0.5 * Tin && span < 1.6 * Tin &&
                    cand->pos + F_eff * L + 5.0 < (double)s->n_in) {
                    blend = clampd(fabs(s->ts - mk->pos) / span, 0.0, 0.5);
                    if (blend > 0.02) mk2 = cand;
                }
            }
        }
        int tier = 0;
        if (F_eff > 1.30) tier = 3;
        else if (F_eff > 1.22) tier = 2;
        else if (F_eff > 1.05) tier = 1;
        /* Soft sqrt COLA energy compensation for voiced overlap changes (exact 1.0 for unvoiced):
         * linear Tout/L normalizes coherent DC sum, whereas sqrt(Tout/L) deliberately balances
         * broadband RMS loudness across pitch shifts (tuned & benchmarked in v1.7.0). */
        const double g = mk->voiced ? pow(clampd(Tout / L, 0.5, 1.5), 0.5) : 1.0;
        int64_t k0 = (int64_t)ceil(s->ts - L), k1 = (int64_t)floor(s->ts + L);
        if (k0 < s->n_emit) k0 = s->n_emit;
        for (int64_t kk = k0; kk <= k1; kk++) {
            double u = (double)kk - s->ts;
            double w = 0.5 + 0.5 * cos(M_PI * u / L);
            double sv = ps_interp(s, mk->pos + F_eff * u, tier);
            if (mk2) sv = (1.0 - blend) * sv + blend * ps_interp(s, mk2->pos + F_eff * u, tier);
            s->y[kk & PS_MASK] += (float)(g * w * sv);
        }
        s->last_L = L;
        s->ts += Tout;
    }
}

/* run analysis + synthesis for everything that became available */
static void ps_run(Psola *s, const PsCtl *c) {
    while (s->n_d >= s->n_fr * PS_HOP + PS_W + PS_MAXLAG + 2) ps_frame(s);
    ps_marks(s);
    ps_synth(s, c);
}

/* emit n samples delayed by s->lat */
static void ps_pull(Psola *s, float *out, int n) {
    int64_t k = s->n_in - n - s->lat;
    for (int i = 0; i < n; i++, k++) {
        if (k < 0) {
            out[i] = 0.0f;
            continue;
        }
        out[i] = s->y[k & PS_MASK];
        s->y[k & PS_MASK] = 0.0f;
        if (s->started && (double)k > s->ts - s->last_L && (double)k > s->first_pos + 4096.0) s->underflows++;
        s->n_emit = k + 1;
    }
}

/* ------------------------------------------------------------------ */
/* Engine                                                              */
/* ------------------------------------------------------------------ */
enum { BK_CEP = 0, BK_PSOLA = 1 };

typedef struct {
    Fifo dry;
    FlagFifo flags;
    unsigned latency; /* samples from input to output (DSP part) */

    Biquad hpf1, hpf2;
    Biquad contour, body, pres, sib, air;
    PitchTracker pt;
    TimbreTracker tt;
    int tt_tick;
    int64_t pt_last_com;
    double prev_ps_f0;
    int pt_voiced_streak;
    int relearn_epoch;
    double extra_lat_ms;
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

    double m_in_sq, m_out_sq, m_peak;
    int m_blocks;

    /* speech backend (PSOLA) + backend switching */
    Psola ps;
    NeuralPolish np;
    int backend;
    unsigned lat_active;
    int sw_phase, sw_hold;
    double sw_gain;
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
        mult = clampd(mult, 0.85, 1.25);
        double f = p->formant * mult;
        /* never shift an already-male voice upward, and avoid hollow/giant over-shifting below ~0.79x */
        if (p->formant <= 1.0) f = clampd(f, fmin(0.79, p->formant), 1.0);
        return clampd(f, 0.7, 1.5);
    }
    double mult = pow(2.0, w * (log2(REF_MALE_GM) - e->tt.est_log2));
    /* conservative range: mainly avoids over-shifting voices that are already bright/feminine,
     * and adds only a little extra for very deep voices */
    mult = clampd(mult, 0.80, 1.15);
    double f = p->formant * mult;
    /* never make a voice more masculine, and never push the resonances far beyond natural female/male
     * ratios (~1.15-1.20): over-shifted formants read as a child / "small person" */
    if (p->formant >= 1.0) f = clampd(f, 1.0, fmax(1.25, p->formant));
    return clampd(f, 0.7, 1.5);
}

static void engine_update_filters(Engine *e, const Params *p) {
    /* gentle anti-"honk" (fem) or anti-"boom" (masc) dip scaled with the formant shift amount */
    double amt = clampd(fabs(e->formant_cur - 1.0) / 0.10, 0.0, 1.5);
    if (p->voice_mode == MODE_MASC)
        bq_peak(&e->contour, 340.0, 1.0, -1.5 * amt);
    else
        bq_peak(&e->contour, 950.0, 0.9, -1.0 * amt);
    e->contour_formant = e->formant_cur;
    bq_lowshelf(&e->body, 180.0, 0.7, p->body_db);
    bq_peak(&e->pres, 3000.0, 1.0, p->pres_db);
    bq_peak(&e->sib, 7000.0, 1.5, p->sib_db);
    bq_highshelf(&e->air, 9500.0, 0.7, p->air_db);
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

static int engine_init(Engine *e, int low_latency, double f0_init, double timbre_init, double h12_init,
                       double conf_init) {
    memset(e, 0, sizeof(*e));

    Params p;
    pthread_mutex_lock(&g_lock);
    p = g_p;
    pthread_mutex_unlock(&g_lock);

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

    fft_init();
    sf_init(&e->sf);
    cep_init(&e->cep, low_latency);
    double h12_start = (!isnan(h12_init) && h12_init > -25.0 && h12_init < 35.0)
                           ? h12_init
                           : ((p.voice_mode == MODE_MASC) ? 6.0 : 10.0);
    e->sf.h12_ema = h12_start;
    e->cep.h12_ema = h12_start;
    e->last_voice_mode = p.voice_mode;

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

    bq_highpass(&e->hpf1, 80.0, 0.5412); /* 4th-order Butterworth: rejects 50/60 Hz mains hum */
    bq_highpass(&e->hpf2, 80.0, 1.3066);
    engine_update_filters(e, &p);
    e->gate_gain = 0.0;
    e->sm_in = pow(10.0, p.input_gain_db / 20.0);
    e->sm_makeup = pow(10.0, p.makeup_db / 20.0);
    e->sm_wet = p.wet;
    e->byp = p.bypass ? 1.0 : 0.0;
    e->lo_blend = (fabs(e->cur_st) < 0.01 && fabs(e->formant_cur - 1.0) < 0.003) ? 0.0 : 1.0;
    e->applied_st = e->cur_st;
    np_init_struct(&e->np, SAMPLE_RATE, (!g_offline || g_np_force_pipe));
    if (p.neural_polish && np_load(&e->np)) {
        e->np.mix = 1.0;
        e->np.prime_left = 0;
    }
    return 0;
}

static void engine_free(Engine *e) {
    np_free(&e->np);
}

/* in: mono block, out: mono block */
static void engine_process(Engine *e, const float *in, float *out) {
    Params p;
    int dirty;
    pthread_mutex_lock(&g_lock);
    p = g_p;
    dirty = g_dirty;
    g_dirty = 0;
    pthread_mutex_unlock(&g_lock);
    if (p.voice_mode != e->last_voice_mode) {
        e->last_voice_mode = p.voice_mode;
        e->spk_cusum = 0.0;
        e->spk_xfade = 0;
        e->sf.h12_ema = (p.voice_mode == MODE_MASC) ? 6.0 : 10.0;
        e->cep.h12_ema = e->sf.h12_ema;
        e->formant_cur = formant_target(e, &p);
        e->fast_slew = SAMPLE_RATE / BLOCK_SIZE;
        engine_update_filters(e, &p);
    }
    if (dirty) engine_update_filters(e, &p);

    pthread_mutex_lock(&g_lock);
    int relearn = g_relearn;
    g_relearn = 0;
    pthread_mutex_unlock(&g_lock);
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

    /* ---- backend: PSOLA for speech, True-Envelope MinPhase Cepstral for singing (pitch off).
     * A switch fades the output out, swaps the path and re-aligns the dry/gate delay, then fades back in. ---- */
    const int want = (p.pitch_mode == PITCH_OFF) ? BK_CEP : BK_PSOLA;
    if (e->sw_phase == 0 && want != e->backend) {
        e->sw_phase = 1;
    } else if (e->sw_phase == 1 && e->sw_gain <= 1e-9) {
        if (want != e->backend) {
            int prev_bk = e->backend;
            e->backend = want;
            if (want == BK_CEP) {
                e->cur_st = 0.0;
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
    if (!p.auto_formant) {
        e->formant_cur = ftgt; /* manual slider: follow immediately */
    } else {
        double fdiff = ftgt - e->formant_cur;
        double fdead = (e->tt.conf > 0.75 && e->spk_xfade == 0) ? 0.006 : 0.0;
        if (fabs(fdiff) > fdead) {
            double frate = (e->spk_xfade > 0 || e->tt.conf < 0.6) ? 0.12 : 0.05;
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
    static float mono[BLOCK_SIZE];
    const double tgt_in = pow(10.0, p.input_gain_db / 20.0);
    const double open_thr = pow(10.0, e->gate_thr_db / 20.0);
    const double close_thr = open_thr * 0.63; /* 4 dB hysteresis */
    const int gate_on = p.auto_gate || p.gate_db > -89.5;
    const double det_c = exp(-1.0 / (0.010 * SAMPLE_RATE));
    double blk_sq = 0.0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        e->sm_in += 0.002 * (tgt_in - e->sm_in);
        double x = isfinite(in[i]) ? (double)in[i] : 0.0;
        double m = bq_run(&e->hpf2, bq_run(&e->hpf1, x * e->sm_in));
        mono[i] = (float)m;
        e->m_in_sq += m * m;
        blk_sq += m * m;
        tt_feed(&e->tt, m);

        e->det_env = det_c * e->det_env + (1.0 - det_c) * m * m;
        double r = sqrt(e->det_env);
        if (!gate_on) e->det_open = 1;
        else if (e->det_open && r < close_thr) e->det_open = 0;
        else if (!e->det_open && r > open_thr) e->det_open = 1;

        fifo_push(&e->dry, mono[i]);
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
        static float sorted[750];
        memcpy(sorted, e->nf_hist, sizeof(float) * (size_t)e->nf_n);
        for (int i = 1; i < e->nf_n; i++) { /* insertion sort, n <= 750, twice a second */
            float v = sorted[i];
            int j = i - 1;
            while (j >= 0 && sorted[j] > v) {
                sorted[j + 1] = sorted[j];
                j--;
            }
            sorted[j + 1] = v;
        }
        e->noise_db = sorted[e->nf_n / 10];
        }
    }

    /* speech path (always analysed: it also feeds the pitch display and is ready for a switch) */
    static float psout[BLOCK_SIZE];
    ps_push(&e->ps, mono, BLOCK_SIZE);
    PsCtl pc = {
        .formant = e->formant_cur,
        .st = (p.pitch_mode == PITCH_OFF) ? 0.0 : e->cur_st,
        .intonation = p.intonation,
        .est_log2 = e->pt.est_log2,
        .iw = iw,
        .inton_on = p.pitch_mode == PITCH_AUTO && e->pt.ready && fabs(p.intonation - 1.0) > 1e-3 && iw > 0.0,
        .voice_mode = p.voice_mode,
    };
    ps_run(&e->ps, &pc);
    ps_pull(&e->ps, psout, BLOCK_SIZE);

    /* ---- Adaptation pipeline fed by Psola's committed Viterbi frames ---- */
    const double snr_min_rms = (e->nf_n >= 94)
                                   ? fmax(pow(10.0, (e->noise_db + 18.0) / 20.0), 0.0025)
                                   : fmax(open_thr * 0.8, 0.0025);
    const int pt_freeze = (p.pitch_mode != PITCH_AUTO);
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
    static double vbs[BLOCK_SIZE], vsf[BLOCK_SIZE], dryb[BLOCK_SIZE], gateb[BLOCK_SIZE];
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double dry = fifo_pop(&e->dry);

        /* look-ahead window over detector flags [k, k + GATE_LOOKAHEAD] */
        FlagFifo *f = &e->flags;
        if (e->backend == BK_CEP) {
            int flg = f->d[f->head];
            f->head = (f->head + 1) & FIFO_MASK;
            f->count--;
            if (flg > 0) e->hold = hold_len;
            else if (e->hold > 0) e->hold--;
            double g_tgt = (flg > 0 || e->hold > 0) ? 1.0 : g_floor;
            double gc = g_tgt > e->gate_gain ? g_att : g_rel;
            e->gate_gain = gc * e->gate_gain + (1.0 - gc) * g_tgt;

            /* Singing / 0 st: pure phase-exact input into single-pass True-Envelope cepstral shifter */
            vbs[i] = dry;
            dryb[i] = e->dl_dry[e->dl_pos];
            e->dl_dry[e->dl_pos] = dry;
            /* cep.lat >= 768 > GATE_LOOKAHEAD (480): reading (dl_pos + GATE_LOOKAHEAD) % dl_len
             * yields g[t - dl_len + GATE_LOOKAHEAD], i.e. exact 10 ms look-ahead with zero extra latency */
            int gp = (e->dl_pos + GATE_LOOKAHEAD) % e->dl_len;
            gateb[i] = e->dl_gate[gp];
            e->dl_gate[e->dl_pos] = e->gate_gain;
            e->dl_pos = (e->dl_pos + 1) % e->dl_len;
        } else {
            e->win_sum -= f->d[f->head];
            f->head = (f->head + 1) & FIFO_MASK;
            f->count--;
            if (f->count > GATE_LOOKAHEAD) e->win_sum += f->d[(f->head + GATE_LOOKAHEAD) & FIFO_MASK];
            if (e->win_sum < 0) e->win_sum = 0;
            if (e->win_sum > 0) e->hold = hold_len;
            else if (e->hold > 0) e->hold--;
            double g_tgt = (e->win_sum > 0 || e->hold > 0) ? 1.0 : g_floor;
            double gc = g_tgt > e->gate_gain ? g_att : g_rel;
            e->gate_gain = gc * e->gate_gain + (1.0 - gc) * g_tgt;

            e->lo_blend += 0.003 * (lo_tgt - e->lo_blend);
            /* PSOLA: full band (formants and fricatives move together, like Praat's change gender) */
            vbs[i] = e->lo_blend * psout[i] + (1.0 - e->lo_blend) * dry;

            /* delay dry and gate by SF_LAT */
            dryb[i] = e->dl_dry[e->dl_pos];
            gateb[i] = e->dl_gate[e->dl_pos];
            e->dl_dry[e->dl_pos] = dry;
            e->dl_gate[e->dl_pos] = e->gate_gain;
            e->dl_pos = (e->dl_pos + 1) % e->dl_len;
        }
    }

    /* source-filter / cepstral stage */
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
    };
    if (e->backend == BK_CEP) {
        cep_process(&e->cep, vbs, vsf, &sc);
        e->applied_st = 0.0;
        e->applied_formant = e->formant_cur;
    } else {
        sf_process(&e->sf, vbs, vsf, &sc);
    }

    /* pass 2: tone, dynamics, mix, limiter */
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double v = vsf[i];
        double dry = dryb[i];
        double gate = gateb[i];

        v = bq_run(&e->contour, v);
        v = bq_run(&e->body, v);
        v = bq_run(&e->pres, v);
        v = bq_run(&e->sib, v);
        v = bq_run(&e->air, v);

        /* soft-knee "optical" compressor with gentle auto makeup */
        if (p.comp > 0.001) {
            double av = fabs(v);
            double cc = av > e->comp_env ? comp_att : comp_rel;
            e->comp_env = cc * e->comp_env + (1.0 - cc) * av;
            double env_db = 20.0 * log10(e->comp_env + 1e-9);
            double over = env_db - thr_db, gr = 0.0;
            if (2.0 * over > knee_db) gr = over * (1.0 / ratio - 1.0);
            else if (2.0 * fabs(over) <= knee_db) {
                double t = over + knee_db / 2.0;
                gr = (1.0 / ratio - 1.0) * t * t / (2.0 * knee_db);
            }
            v *= pow(10.0, (gr + 3.0 * p.comp) / 20.0);
        }

        e->sm_makeup += 0.002 * (tgt_mk - e->sm_makeup);
        e->sm_wet += 0.002 * (p.wet - e->sm_wet);
        v *= e->sm_makeup;
        if (gate > 0.5) {
            e->lvl_acc += v * v;
            e->lvl_n++;
        }
        e->lvl_sm += 0.0005 * (lvl_target - e->lvl_sm);
        v *= e->lvl_sm;
        double y = e->sm_wet * v + (1.0 - e->sm_wet) * dry;
        y *= gate;
        e->byp += 0.002 * ((p.bypass ? 1.0 : 0.0) - e->byp);
        y = (1.0 - e->byp) * y + e->byp * dry;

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
        y *= e->sw_gain;

        if (!isfinite(y)) y = 0.0;
        out[i] = (float)y;
    }
    np_process(&e->np, out, BLOCK_SIZE, p.neural_polish, p.voice_mode);
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double y = isfinite(out[i]) ? (double)out[i] : 0.0;
        /* soft limiter (tanh knee above -1.9 dBFS, hard ceiling -0.5 dBFS) */
        double ay = fabs(y), knee = ceil_lin * 0.85;
        if (ay > knee) {
            double span = ceil_lin - knee;
            double lim = knee + span * tanh((ay - knee) / span);
            y = y >= 0 ? lim : -lim;
        }
        out[i] = (float)y;
        e->m_out_sq += y * y;
        if (fabs(y) > e->m_peak) e->m_peak = fabs(y);
    }
    /* leveller: steer voiced output RMS toward -20 dBFS, max 2 dB/s, range -6..+12 dB */
    int lvl_voiced = (e->backend == BK_CEP) ? e->cep.voiced : (e->ps.last_f0 > 0.0f);
    if (p.auto_level && e->lvl_n >= BLOCK_SIZE / 2 && lvl_voiced) {
        double lvl = 10.0 * log10(e->lvl_acc / e->lvl_n + 1e-12);
        e->lvl_db = lvl;
        /* lvl is measured before the leveller gain, so steer the gain toward the gain that would put
         * this block at -20 dBFS (the old version integrated the raw error and always ran into a limit) */
        double err = (-20.0 - lvl) - e->lvl_gain_db;
        e->lvl_gain_db += clampd(0.04 * err, -0.0105, 0.0105);
        e->lvl_gain_db = clampd(e->lvl_gain_db, -6.0, 12.0);
    }
    e->lvl_acc = 0.0;
    e->lvl_n = 0;
    e->m_blocks++;
}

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
    pthread_mutex_unlock(&g_lock);
    fprintf(fp,
            "METER in=%.1f out=%.1f peak=%.1f gate=%.2f f0=%.1f f0est=%.1f st=%.2f pready=%d pprog=%.2f "
            "formant=%.3f timbre=%.0f tprog=%.2f gthr=%.1f noise=%.1f lvl=%.1f ct=%.2f h1=%.1f lat=%.0f bk=%d "
            "vbins=%d sw=%d h12=%.1f conf=%.2f rep=%d np=%d\n",
            10.0 * log10(e->m_in_sq / n + 1e-12), 10.0 * log10(e->m_out_sq / n + 1e-12),
            20.0 * log10(e->m_peak + 1e-9), e->gate_gain, (double)e->ps.last_f0,
            e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0, e->cur_st, e->pt.ready, pitch_prog, e->formant_cur,
            e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0, timbre_prog, e->gate_thr_db, e->noise_db,
            e->lvl_gain_db, e->contour_st, e->backend == BK_CEP ? e->cep.h1_boost_db : e->sf.h1_boost_db,
            1000.0 * (e->latency + 3 * BLOCK_SIZE) / SAMPLE_RATE + e->extra_lat_ms + np_lat_ms, e->backend,
            e->tt.n_vbins, e->spk_sw_count, e->backend == BK_CEP ? e->cep.h12_ema : e->sf.h12_ema, prof_conf, e->relearn_epoch,
            (__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && e->np.mix > 0.5)
                ? 1
                : (__atomic_load_n(&e->np.init_tried, __ATOMIC_ACQUIRE) &&
                   !__atomic_load_n(&e->np.available, __ATOMIC_ACQUIRE) && np_en)
                      ? -1
                      : 0);
    fflush(fp);
    e->m_in_sq = e->m_out_sq = e->m_peak = 0.0;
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
    double np_ready_ms = (__atomic_load_n(&e.np.available, __ATOMIC_ACQUIRE) && g_p.neural_polish)
                             ? (1000.0 * __atomic_load_n(&e.np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                             : 0.0;
    fprintf(stderr, "READY latency_ms=%.1f latency_samples=%u mode=%s\n",
            1000.0 * e.latency / SAMPLE_RATE + np_ready_ms, e.latency, low_latency ? "short" : "standard");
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
    fprintf(stderr,
            "DONE underflows_dry=%u f0_est=%.1f shift_st=%.2f timbre=%.0f "
            "formant=%.3f noise=%.1f gthr=%.1f lvl=%.1f sf_voiced=%.3f sf_fric=%.3f h12=%.1f h1boost=%.1f "
            "ps_underflows=%u ps_voiced=%.3f backend=%s ps_lat=%d final_latency=%u vbins=%d sw=%d\n",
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
            e.backend == BK_PSOLA ? "psola" : "cepstral", e.ps.lat, e.latency, e.tt.n_vbins, e.spk_sw_count);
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
        else if (!strcmp(argv[i], "--set") && i + 1 < argc) {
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
#ifdef _WIN32
    if (list_devs) return win_list_devices();
#else
    (void)list_devs;
    (void)echo_cancel;
#endif
    if (!in_dev || !out_dev) {
        fprintf(stderr, "Usage: %s --in <source> --out <sink> [--mon <sink>] [--low-latency 0|1] "
                        "[--echo-cancel 0|1] [--f0-init Hz] [--timbre-init Hz] [--h12-init dB] [--conf-init 0..1] "
                        "[--set key=value ...]\n",
                argv[0]);
        return 1;
    }
    if (mon_dev) snprintf(g_mon.dev, sizeof(g_mon.dev), "%s", mon_dev);

#ifdef _WIN32
    signal(SIGINT, handle_sig);
    signal(SIGTERM, handle_sig);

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
    const ma_device_id *in_id = win_find_device(cap, ncap, in_dev);
    if (!in_id) {
        fprintf(stderr, "ERROR microphone not found: %s\n", in_dev);
        ma_context_uninit(&ctx);
        return 2;
    }
    const ma_device_id *out_id = win_find_device(play, nplay, out_dev);
    if (!out_id) {
        fprintf(stderr, "ERROR virtual output not found: %s (install VB-Cable)\n", out_dev);
        ma_context_uninit(&ctx);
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

    if (ma_device_start(&dev_in) != MA_SUCCESS || ma_device_start(&dev_out) != MA_SUCCESS) {
        fprintf(stderr, "ERROR failed to start audio streams\n");
        if (has_loop) ma_device_uninit(&dev_loop);
#ifdef N3K0_HAVE_AEC
        if (aec) aec_free(aec);
#endif
        if (has_mon) ma_device_uninit(&dev_mon);
        ma_device_uninit(&dev_out);
        ma_device_uninit(&dev_in);
        engine_free(&e);
        ma_context_uninit(&ctx);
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
    pthread_mutex_unlock(&g_lock);
    double np_ready_ms = (__atomic_load_n(&e.np.available, __ATOMIC_ACQUIRE) && np_init_en)
                             ? (1000.0 * __atomic_load_n(&e.np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                             : 0.0;
    double lat_ms = 1000.0 * (e.latency + 3 * BLOCK_SIZE) / SAMPLE_RATE + e.extra_lat_ms + np_ready_ms;
    fprintf(stderr, "READY latency_ms=%.0f mode=%s aec=%d\n", lat_ms, low_latency ? "short" : "standard", has_loop);
    fflush(stderr);

    pthread_t th_in;
    int th_in_ok = (pthread_create(&th_in, NULL, stdin_thread, NULL) == 0);

    float in[BLOCK_SIZE], out[BLOCK_SIZE], ref[BLOCK_SIZE];
    while (g_running) {
        pthread_mutex_lock(&g_in_ring.lock);
        while (g_running && g_in_ring.count < BLOCK_SIZE) {
            struct timespec ts;
            clock_gettime(CLOCK_REALTIME, &ts);
            ts.tv_nsec += 50000000L;
            if (ts.tv_nsec >= 1000000000L) {
                ts.tv_sec++;
                ts.tv_nsec -= 1000000000L;
            }
            if (pthread_cond_timedwait(&g_in_ring.cond, &g_in_ring.lock, &ts) == ETIMEDOUT) break;
        }
        if (!g_running || g_in_ring.count < BLOCK_SIZE) {
            pthread_mutex_unlock(&g_in_ring.lock);
            continue;
        }
        for (int i = 0; i < BLOCK_SIZE; i++) in[i] = g_in_ring.buf[(g_in_ring.rpos + i) % MON_RING_CAP];
        g_in_ring.rpos = (g_in_ring.rpos + BLOCK_SIZE) % MON_RING_CAP;
        g_in_ring.count -= BLOCK_SIZE;
        pthread_mutex_unlock(&g_in_ring.lock);

#ifdef N3K0_HAVE_AEC
        if (aec && has_loop) {
            unsigned rn;
            int aec_iters = 0;
            while (aec_iters++ < 8 && (rn = wring_pop_nb(&g_aec_ref, ref, BLOCK_SIZE)) > 0) aec_render(aec, ref, (int)rn);
            aec_process(aec, in, BLOCK_SIZE);
        }
#else
        (void)ref;
#endif
        engine_process(&e, in, out);
        wring_push(&g_out_ring, out, BLOCK_SIZE, 3072);
        int mon_on;
        pthread_mutex_lock(&g_lock);
        mon_on = g_p.mon_enable;
        pthread_mutex_unlock(&g_lock);
        if (mon_on && has_mon) mon_push(out, BLOCK_SIZE);
        wav_write(out, BLOCK_SIZE);
        engine_meter(&e, stdout);
    }

    g_running = 0;
    wake_all();
    if (th_in_ok) pthread_join(th_in, NULL);
    wav_stop();
    if (has_loop) ma_device_uninit(&dev_loop);
#ifdef N3K0_HAVE_AEC
    if (aec) aec_free(aec);
#endif
    if (has_mon) ma_device_uninit(&dev_mon);
    ma_device_uninit(&dev_out);
    ma_device_uninit(&dev_in);
    engine_free(&e);
    if (g_f0dump) { fclose(g_f0dump); g_f0dump = NULL; }
    ma_context_uninit(&ctx);
    return 0;
#else
    prctl(PR_SET_PDEATHSIG, SIGTERM); /* never outlive the GUI */
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = handle_sig;
    sigaction(SIGINT, &sa, NULL);
    sigaction(SIGTERM, &sa, NULL);
    signal(SIGPIPE, SIG_IGN);

    if (!strcmp(in_dev, "N3K0_VoiceChanger_Mic") || !strcmp(in_dev, "N3K0_VoiceChanger_Sink") ||
        !strcmp(in_dev, "N3K0_VoiceChanger_Sink.monitor")) {
        fprintf(stderr, "ERROR refusing to capture own virtual device '%s' (would cause feedback loop)\n", in_dev);
        return 2;
    }
    /* Pin PipeWire-Pulse streams so WirePlumber never reroutes Mic Capture onto the virtual mic
     * when 'Make it the system default mic while live' switches the system default source.
     * Preserve any user-supplied PULSE_PROP entries instead of overwriting them.
     * Note: N3K0_VoiceChanger_AEC is intentionally NOT refused above because the GUI passes it
     * as --in when Linux WebRTC echo cancellation is enabled. */
    const char *prev_pp = getenv("PULSE_PROP");
    if (prev_pp && prev_pp[0]) {
        if (!strstr(prev_pp, "node.dont-reconnect")) {
            size_t cap = strlen(prev_pp) + 32;
            char *merged = (char *)malloc(cap);
            if (merged) {
                snprintf(merged, cap, "%s node.dont-reconnect=true", prev_pp);
                setenv("PULSE_PROP", merged, 1);
                free(merged);
            }
        }
    } else {
        setenv("PULSE_PROP", "node.dont-reconnect=true", 1);
    }

    if (load_pulse_simple() != 0) return 1;

    const pa_sample_spec ss_in = {PA_SAMPLE_FLOAT32LE, SAMPLE_RATE, 1};
    const pa_sample_spec ss_out = {PA_SAMPLE_FLOAT32LE, SAMPLE_RATE, 2};
    const pa_buffer_attr rec_attr = {(uint32_t)-1, (uint32_t)-1, (uint32_t)-1, (uint32_t)-1,
                                     BLOCK_SIZE * sizeof(float)};
    const pa_buffer_attr play_attr = {(uint32_t)-1, BLOCK_SIZE * 2 * sizeof(float) * 4, (uint32_t)-1, (uint32_t)-1,
                                      (uint32_t)-1};
    int err = 0;
    /* mono capture: PipeWire downmixes the mic properly (a stereo mic with one dead
     * channel no longer loses 6 dB, and true stereo mics are summed by the server) */
    pa_simple *pa_in =
        p_pa_simple_new(NULL, "N3K0 Voice Changer", PA_STREAM_RECORD, in_dev, "Mic Capture", &ss_in, NULL, &rec_attr, &err);
    if (!pa_in) {
        fprintf(stderr, "ERROR cannot open microphone '%s': %s\n", in_dev, pa_err(err));
        return 2;
    }
    pa_simple *pa_out = p_pa_simple_new(NULL, "N3K0 Voice Changer", PA_STREAM_PLAYBACK, out_dev, "Processed Voice",
                                        &ss_out, NULL, &play_attr, &err);
    if (!pa_out) {
        fprintf(stderr, "ERROR cannot open virtual output '%s': %s\n", out_dev, pa_err(err));
        p_pa_simple_free(pa_in);
        return 3;
    }

    static Engine e;
    if (engine_init(&e, low_latency, f0_init, timbre_init, h12_init, conf_init) != 0) {
        fprintf(stderr, "ERROR cannot initialise DSP engine\n");
        p_pa_simple_free(pa_in);
        p_pa_simple_free(pa_out);
        return 4;
    }

    /* end-to-end estimate: DSP + capture fragment + playback target */
    pthread_mutex_lock(&g_lock);
    int np_init_en = g_p.neural_polish;
    pthread_mutex_unlock(&g_lock);
    double np_ready_ms = (__atomic_load_n(&e.np.available, __ATOMIC_ACQUIRE) && np_init_en)
                             ? (1000.0 * __atomic_load_n(&e.np.active_lat, __ATOMIC_ACQUIRE) / SAMPLE_RATE)
                             : 0.0;
    double lat_ms = 1000.0 * (e.latency + BLOCK_SIZE + 2 * BLOCK_SIZE) / SAMPLE_RATE + np_ready_ms;
    fprintf(stderr, "READY latency_ms=%.0f mode=%s\n", lat_ms, low_latency ? "short" : "standard");
    fflush(stderr);

    pthread_t th_in, th_mon;
    int th_in_ok = (pthread_create(&th_in, NULL, stdin_thread, NULL) == 0);
    int th_mon_ok = (pthread_create(&th_mon, NULL, monitor_thread, NULL) == 0);

    float in[BLOCK_SIZE], out[BLOCK_SIZE], st[BLOCK_SIZE * 2];
    int rc = 0;
    while (g_running) {
        if (p_pa_simple_read(pa_in, in, sizeof(in), &err) < 0) {
            if (g_running) {
                fprintf(stderr, "ERROR microphone read failed: %s\n", pa_err(err));
                rc = 5;
            }
            break;
        }
        engine_process(&e, in, out);
        for (int i = 0; i < BLOCK_SIZE; i++) st[2 * i] = st[2 * i + 1] = out[i];
        if (p_pa_simple_write(pa_out, st, sizeof(st), &err) < 0) {
            if (g_running) {
                fprintf(stderr, "ERROR virtual output write failed: %s\n", pa_err(err));
                rc = 6;
            }
            break;
        }
        int mon_on;
        pthread_mutex_lock(&g_lock);
        mon_on = g_p.mon_enable;
        pthread_mutex_unlock(&g_lock);
        if (mon_on && g_mon.dev[0]) mon_push(out, BLOCK_SIZE);
        engine_meter(&e, stdout);
    }

    g_running = 0;
    wake_all();
    if (th_mon_ok) pthread_join(th_mon, NULL);
    if (th_in_ok) pthread_join(th_in, NULL);
    engine_free(&e);
    if (g_f0dump) { fclose(g_f0dump); g_f0dump = NULL; }
    p_pa_simple_free(pa_in);
    p_pa_simple_free(pa_out);
    return rc;
#endif
}
