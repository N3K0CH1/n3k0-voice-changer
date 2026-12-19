/*
 * N3K0 Live Voice Changer - realtime DSP engine
 *
 * Signal flow (mono, 48 kHz, 512-sample blocks):
 *
 *   mic -> input gain -> 80 Hz 4th-order HPF -+-> pitch tracker (YIN @ 12 kHz)  -> speaker's average pitch, auto shift
 *                                             +-> timbre tracker (LPC @ 16 kHz) -> auto formant ratio (speaker-adaptive)
 *                                             +-> noise-floor tracker           -> auto gate threshold
 *                                             +-> SPEECH (auto / fixed pitch): PSOLA engine - NCCF + fixed-lag Viterbi
 *                                             |     pitch, pitch-synchronous grains re-spaced to the new period and
 *                                             |     read F x faster (formants), rise-biased intonation per period
 *                                             +-> SINGING (pitch off): RubberBand A (formants F) < crossover <
 *                                             |     RubberBand B (formants kept), LR4 band split
 *                                             +-> delayed dry (identity bypass, wet/dry, A/B bypass)
 *   speech/singing path -> Source-Filter STFT (non-uniform Fant warp, adaptive H1 weight, pulse-synchronous
 *            breathiness, fricative lift) -> tone EQ -> soft optical compressor -> leveller
 *         -> look-ahead expander/gate -> wet/dry + bypass -> -0.5 dBFS soft limiter
 *         -> virtual sink (+ optional monitor)
 *
 * Control protocol on stdin (one command per line):
 *   set <key> <value>
 *   quit
 * Telemetry on stdout (key=value pairs):
 *   METER in= out= peak= gate= f0= f0est= st= pready= pprog= formant= timbre= tprog= gthr= noise= lvl= ct= h1=
 *         lat= (end-to-end estimate, ms) bk= (0 RubberBand, 1 PSOLA)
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
#include <rubberband/rubberband-c.h>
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

#define SAMPLE_RATE 48000
#define BLOCK_SIZE 512
#define FIFO_CAP 32768 /* power of two */
#define FIFO_MASK (FIFO_CAP - 1)
#define MON_RING_CAP 16384
#define CUSHION 768          /* jitter cushion for RubberBand output (16 ms); dynamic pitch needs headroom */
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
static void bq_lowpass(Biquad *b, double fc, double q) {
    double w = 2.0 * M_PI * fc / SAMPLE_RATE, c = cos(w), al = sin(w) / (2.0 * q);
    bq_set(b, (1 - c) / 2, 1 - c, (1 - c) / 2, 1 + al, -2 * c, 1 - al);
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
    b->z1 = b->b1 * x - b->a1 * y + b->z2;
    b->z2 = b->b2 * x - b->a2 * y;
    return y;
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
    double crossover;   /* band split frequency */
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
} Params;

static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static Params g_p = {
    .voice_mode = MODE_FEM,
    .formant = 1.19,
    .pitch_mode = PITCH_AUTO,
    .pitch_st = 6.0,
    .target_hz = 185.0,
    .max_st = 8.0,
    .crossover = 5000.0,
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
};
static int g_dirty = 1;
static int g_relearn = 0;
static volatile sig_atomic_t g_running = 1;

static double clampd(double v, double lo, double hi) {
    if (!isfinite(v)) return lo;
    return v < lo ? lo : (v > hi ? hi : v);
}

static void apply_param(const char *key, double v) {
    if (!isfinite(v)) return;
    pthread_mutex_lock(&g_lock);
    Params *p = &g_p;
    if (!strcmp(key, "voice_mode")) p->voice_mode = (int)clampd(floor(v + 0.5), 0, 1);
    else if (!strcmp(key, "formant")) p->formant = clampd(v, 0.7, 1.5);
    else if (!strcmp(key, "pitch_mode")) p->pitch_mode = (int)clampd(floor(v + 0.5), 0, 2);
    else if (!strcmp(key, "pitch_st")) p->pitch_st = clampd(v, -12.0, 12.0);
    else if (!strcmp(key, "target_hz")) p->target_hz = clampd(v, 80.0, 400.0);
    else if (!strcmp(key, "max_st")) p->max_st = clampd(v, 0.0, 12.0);
    else if (!strcmp(key, "crossover")) p->crossover = clampd(v, 1500.0, 12000.0);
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
    else if (!strcmp(key, "relearn")) { if (v >= 0.5) g_relearn = 1; }
    g_dirty = 1;
    pthread_mutex_unlock(&g_lock);
}

static int apply_kv(const char *kv) {
    char key[64];
    const char *eq = strchr(kv, '=');
    if (!eq || (size_t)(eq - kv) >= sizeof(key)) return -1;
    memcpy(key, kv, (size_t)(eq - kv));
    key[eq - kv] = '\0';
    apply_param(key, atof(eq + 1));
    return 0;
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
    wring_push(&g_in_ring, (const float *)in, (unsigned)frames, BLOCK_SIZE * 6);
}

static void win_loop_cb(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    (void)dev;
    (void)out;
    if (!in || frames == 0) return;
    wring_push(&g_aec_ref, (const float *)in, (unsigned)frames, BLOCK_SIZE * 6);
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
    if (g_mon.count > BLOCK_SIZE * 4) {
        unsigned drop = g_mon.count - BLOCK_SIZE * 2;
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

static void wav_stop(void) {
    pthread_mutex_lock(&g_wav.lock);
    if (g_wav.fp) {
        unsigned char hdr[44];
        memset(hdr, 0, sizeof(hdr));
        memcpy(hdr, "RIFF", 4);
        wav_put_u32(hdr + 4, 36 + g_wav.data_bytes);
        memcpy(hdr + 8, "WAVEfmt ", 8);
        wav_put_u32(hdr + 16, 16);
        wav_put_u16(hdr + 20, 1); /* PCM */
        wav_put_u16(hdr + 22, 1); /* mono */
        wav_put_u32(hdr + 24, SAMPLE_RATE);
        wav_put_u32(hdr + 28, SAMPLE_RATE * 2);
        wav_put_u16(hdr + 32, 2);
        wav_put_u16(hdr + 34, 16);
        memcpy(hdr + 36, "data", 4);
        wav_put_u32(hdr + 40, g_wav.data_bytes);
        fseek(g_wav.fp, 0, SEEK_SET);
        fwrite(hdr, 1, sizeof(hdr), g_wav.fp);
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
        unsigned char zeros[44];
        memset(zeros, 0, sizeof(zeros));
        fwrite(zeros, 1, sizeof(zeros), fp);
        g_wav.fp = fp;
        g_wav.data_bytes = 0;
    } else {
        fprintf(stderr, "WARN cannot open recording file: %s\n", path);
    }
    pthread_mutex_unlock(&g_wav.lock);
}

static void wav_write(const float *mono, int n) {
    int16_t pcm[BLOCK_SIZE];
    if (n > BLOCK_SIZE) n = BLOCK_SIZE;
    pthread_mutex_lock(&g_wav.lock);
    if (g_wav.fp) {
        for (int i = 0; i < n; i++) {
            float v = mono[i];
            if (!isfinite(v)) v = 0.0f;
            else if (v > 1.0f) v = 1.0f;
            else if (v < -1.0f) v = -1.0f;
            pcm[i] = (int16_t)(v * 32767.0f);
        }
        size_t wr = fwrite(pcm, sizeof(int16_t), (size_t)n, g_wav.fp);
        g_wav.data_bytes += (uint32_t)(wr * sizeof(int16_t));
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
    const pa_buffer_attr attr = {(uint32_t)-1, BLOCK_SIZE * 2 * sizeof(float) * 3, (uint32_t)-1, (uint32_t)-1,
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
        if (g_mon.count > BLOCK_SIZE * 4) {
            unsigned drop = g_mon.count - BLOCK_SIZE * 2;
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
    char buf[4096];
    while (g_running && fgets(buf, (int)sizeof(buf), stdin) != NULL) {
        handle_line(buf);
    }
    g_running = 0;
    wake_all();
    return NULL;
#else
    char buf[4096];
    size_t len = 0;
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
            handle_line(start);
            start = nl + 1;
        }
        len = strlen(start);
        memmove(buf, start, len);
        if (len >= sizeof(buf) - 1) len = 0; /* overlong garbage line */
    }
    return NULL;
#endif
}

/* ------------------------------------------------------------------ */
/* YIN pitch tracker on a 12 kHz decimated copy of the input           */
/* ------------------------------------------------------------------ */
#define PT_DECIM 4
#define PT_SR (SAMPLE_RATE / PT_DECIM)
#define PT_BUF 1024
#define PT_W 300
#define PT_MINLAG 22  /* ~545 Hz */
#define PT_MAXLAG 171 /* ~70 Hz (stays clear of 50/60 Hz mains hum) */
#define PT_INIT_N 15

typedef struct {
    Biquad aa1, aa2;
    float buf[PT_BUF];
    unsigned wpos, filled, phase;
    double f0_now;
    double est_log2; /* log2(Hz) running estimate of the speaker's average pitch */
    int ready, init_n, outliers;
    int speaker_changed; /* set when a consistently different voice forced a relearn */
    double init_vals[PT_INIT_N];
    double hist[3], f0_med;
    int hist_n, was_voiced;
} PitchTracker;

static void pt_init(PitchTracker *t, double f0_init) {
    memset(t, 0, sizeof(*t));
    bq_lowpass_sr(&t->aa1, 2200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&t->aa2, 2200.0, 1.3066, SAMPLE_RATE);
    if (f0_init >= 70.0 && f0_init <= 500.0) {
        t->est_log2 = log2(f0_init);
        t->ready = 1;
    }
}

static inline void pt_feed(PitchTracker *t, double x) {
    double y = bq_run(&t->aa2, bq_run(&t->aa1, x));
    if (++t->phase >= PT_DECIM) {
        t->phase = 0;
        t->buf[t->wpos] = (float)y;
        t->wpos = (t->wpos + 1) % PT_BUF;
        if (t->filled < PT_BUF) t->filled++;
    }
}

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static void pt_analyze(PitchTracker *t, double min_rms, int freeze) {
    const int N = PT_W + PT_MAXLAG + 1;
    t->was_voiced = t->f0_now > 0.0;
    t->f0_now = 0.0;
    t->f0_med = 0.0;
    if (t->filled < (unsigned)N) return;
    float x[PT_W + PT_MAXLAG + 1];
    unsigned start = (t->wpos + PT_BUF - (unsigned)N) % PT_BUF;
    double e = 0.0;
    for (int i = 0; i < N; i++) {
        x[i] = t->buf[(start + (unsigned)i) % PT_BUF];
        if (i < PT_W) e += (double)x[i] * x[i];
    }
    if (sqrt(e / PT_W) < min_rms) {
        if (!freeze && t->outliers > 0) t->outliers--;
        return;
    }

    double cm[PT_MAXLAG + 2];
    double run = 0.0;
    cm[0] = 1.0;
    for (int tau = 1; tau <= PT_MAXLAG + 1; tau++) {
        double s = 0.0;
        for (int j = 0; j < PT_W; j++) {
            double df = (double)x[j] - x[j + tau];
            s += df * df;
        }
        run += s;
        cm[tau] = run > 0 ? s * tau / run : 1.0;
    }
    int best = -1;
    for (int tau = PT_MINLAG; tau <= PT_MAXLAG; tau++) {
        if (cm[tau] < 0.15) {
            while (tau + 1 <= PT_MAXLAG && cm[tau + 1] < cm[tau]) tau++;
            best = tau;
            break;
        }
    }
    if (best < 0) return;
    double a = cm[best - 1], b = cm[best], c = cm[best + 1];
    double den = a - 2 * b + c, shift = (fabs(den) > 1e-12) ? 0.5 * (a - c) / den : 0.0;
    double f0 = PT_SR / ((double)best + clampd(shift, -1.0, 1.0));
    if (f0 < 70.0 || f0 > 550.0) return;
    /* octave-error correction against the learned average (halving/doubling errors) */
    if (t->ready) {
        double d = log2(f0) - t->est_log2;
        double nd = d - floor(d + 0.5);
        if (fabs(d) > 0.75 && fabs(nd) < 0.2) f0 = pow(2.0, t->est_log2 + nd);
    }
    t->f0_now = f0;
    /* 3-point median over consecutive voiced frames for the intonation contour */
    if (!t->was_voiced) t->hist_n = 0;
    t->hist[t->hist_n % 3] = f0;
    t->hist_n++;
    if (t->hist_n >= 3) {
        double h0 = t->hist[0], h1 = t->hist[1], h2 = t->hist[2];
        t->f0_med = fmax(fmin(h0, h1), fmin(fmax(h0, h1), h2));
    } else {
        t->f0_med = f0;
    }
    if (freeze) return; /* fixed/singing modes keep learned pitch & speaker state frozen */

    double l = log2(f0);
    if (!t->ready) {
        t->init_vals[t->init_n++] = l;
        if (t->init_n >= PT_INIT_N) {
            qsort(t->init_vals, PT_INIT_N, sizeof(double), cmp_double);
            t->est_log2 = t->init_vals[PT_INIT_N / 2];
            t->ready = 1;
            t->outliers = 0;
        }
        return;
    }
    if (fabs(l - t->est_log2) < 0.75) {
        /* ~3 s time constant of voiced speech: follows the speaker, not the intonation */
        const double alpha = 1.0 - exp(-((double)BLOCK_SIZE / SAMPLE_RATE) / 3.0);
        t->est_log2 += alpha * (l - t->est_log2);
        t->outliers = 0;
    } else if (fabs(l - t->est_log2) >= 0.75 && ++t->outliers > 80) { /* consistently different voice -> relearn */
        t->ready = 0;
        t->init_n = 0;
        t->outliers = 0;
        t->speaker_changed = 1;
    }
}

static void pt_reset(PitchTracker *t) {
    t->ready = 0;
    t->init_n = 0;
    t->outliers = 0;
}

/* ------------------------------------------------------------------ */
/* Timbre (vocal-tract) tracker: LPC formant estimates on a 16 kHz     */
/* copy of voiced input. Tracks the geometric mean of F1..F3, which is */
/* inversely proportional to vocal-tract length and is what makes a    */
/* voice sound large/male or small/female independent of pitch.        */
/* ------------------------------------------------------------------ */
#define TT_DECIM 3
#define TT_SR (SAMPLE_RATE / TT_DECIM)
#define TT_BUF 2048
#define TT_N 512
#define TT_P 18
#define TT_NF 320
#define TT_FLO 150.0
#define TT_FHI 4600.0
#define TT_INIT_N 25
#define REF_MALE_GM 1163.0   /* this estimator's median for adult male speakers (calibrated on Mini LibriSpeech:
                                male 1163, female 1385 -> ratio 1.19, matching Peterson & Barney's ~1.17) */
#define REF_FEMALE_GM 1385.0 /* this estimator's median for adult female speakers (Mini LibriSpeech) */

static double tt_cos[TT_NF][TT_P + 1], tt_sin[TT_NF][TT_P + 1];
static int tt_tables_ready = 0;

typedef struct {
    Biquad aa1, aa2;
    float buf[TT_BUF];
    unsigned wpos, filled, phase;
    double est_log2; /* log2(Hz) of the speaker's average formant geometric mean */
    int ready, init_n, outliers, frames, relearning;
    double init_vals[TT_INIT_N];
    double last_gm;
} TimbreTracker;

static void tt_init(TimbreTracker *t, double gm_init) {
    memset(t, 0, sizeof(*t));
    bq_lowpass_sr(&t->aa1, 6200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&t->aa2, 6200.0, 1.3066, SAMPLE_RATE);
    if (!tt_tables_ready) {
        for (int k = 0; k < TT_NF; k++) {
            double f = TT_FLO + (TT_FHI - TT_FLO) * k / (TT_NF - 1);
            for (int j = 0; j <= TT_P; j++) {
                tt_cos[k][j] = cos(2.0 * M_PI * f * j / TT_SR);
                tt_sin[k][j] = sin(2.0 * M_PI * f * j / TT_SR);
            }
        }
        tt_tables_ready = 1;
    }
    if (gm_init >= 800.0 && gm_init <= 2200.0) {
        t->est_log2 = log2(gm_init);
        t->ready = 1;
        t->frames = 150; /* remembered profile: trusted but still adapting */
    }
}

static void tt_reset(TimbreTracker *t) {
    t->ready = 0;
    t->init_n = 0;
    t->outliers = 0;
    t->frames = 0;
    t->relearning = 0;
}

static void tt_relearn(TimbreTracker *t) {
    if (!t->ready) {
        tt_reset(t);
        return;
    }
    t->init_n = 0;
    t->outliers = 0;
    t->relearning = 1;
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

/* returns 1 if a frame was accepted */
static int tt_analyze(TimbreTracker *t, double f0_now) {
    if (t->filled < TT_N + 1) return 0;
    double x[TT_N], r[TT_P + 1], a[TT_P + 1], tmp[TT_P + 1];
    unsigned start = (t->wpos + TT_BUF - TT_N - 1) % TT_BUF;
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
    r[0] *= 1.0001; /* white-noise correction */
    for (int k = 1; k <= TT_P; k++) r[k] *= exp(-0.5 * pow(2.0 * M_PI * 80.0 * k / TT_SR, 2)); /* lag window */

    /* Levinson-Durbin */
    double err = r[0];
    memset(a, 0, sizeof(a));
    a[0] = 1.0;
    for (int i = 1; i <= TT_P; i++) {
        double acc = r[i];
        for (int j = 1; j < i; j++) acc += a[j] * r[i - j];
        double k = -acc / err;
        if (fabs(k) >= 1.0) return 0;
        memcpy(tmp, a, sizeof(a));
        for (int j = 1; j < i; j++) a[j] = tmp[j] + k * tmp[i - j];
        a[i] = k;
        err *= (1.0 - k * k);
        if (err <= 0.0) return 0;
    }

    /* LPC envelope on a grid and peak picking */
    double env[TT_NF];
    for (int k = 0; k < TT_NF; k++) {
        double re = 0.0, im = 0.0;
        for (int j = 0; j <= TT_P; j++) {
            re += a[j] * tt_cos[k][j];
            im -= a[j] * tt_sin[k][j];
        }
        env[k] = -10.0 * log10(re * re + im * im + 1e-20);
    }
    double pk[24];
    int np = 0;
    const double df = (TT_FHI - TT_FLO) / (TT_NF - 1);
    for (int k = 1; k < TT_NF - 1 && np < 24; k++) {
        if (env[k] > env[k - 1] && env[k] >= env[k + 1]) {
            double den = env[k - 1] - 2.0 * env[k] + env[k + 1];
            double sh = fabs(den) > 1e-12 ? 0.5 * (env[k - 1] - env[k + 1]) / den : 0.0;
            pk[np++] = TT_FLO + df * (k + clampd(sh, -0.5, 0.5));
        }
    }
    /* exclude fundamental pitch F0 so high/light voices don't lock F1 onto F0 */
    const double f1_lo = fmax(250.0, 1.15 * f0_now);
    double F1 = 0, F2 = 0, F3 = 0;
    for (int i = 0; i < np; i++) {
        double f = pk[i];
        if (!F1) {
            if (f >= f1_lo && f <= 1000.0) F1 = f;
        } else if (!F2) {
            if (f >= F1 + 250.0 && f <= 2900.0) F2 = f;
        } else if (!F3) {
            if (f >= fmax(F2 + 250.0, 1600.0) && f <= 3900.0) F3 = f;
        }
    }
    if (!F1 || !F2 || !F3) return 0;
    double g = (log2(F1) + log2(F2) + log2(F3)) / 3.0;
    t->last_gm = pow(2.0, g);

    if (!t->ready || t->relearning) {
        t->init_vals[t->init_n++] = g;
        if (t->init_n >= TT_INIT_N) {
            qsort(t->init_vals, TT_INIT_N, sizeof(double), cmp_double);
            t->est_log2 = t->init_vals[TT_INIT_N / 2];
            t->ready = 1;
            t->relearning = 0;
            t->frames = TT_INIT_N;
            t->outliers = 0;
        }
        return 1;
    }
    if (fabs(g - t->est_log2) < 0.45) {
        /* ~6 s of voiced analysis frames: averages over many different vowels */
        const double alpha = 1.0 - exp(-(2.0 * BLOCK_SIZE / SAMPLE_RATE) / 6.0);
        t->est_log2 += alpha * (g - t->est_log2);
        if (t->frames < 100000) t->frames++;
        if (t->outliers > 0) t->outliers--;
    } else if (++t->outliers > 150) {
        tt_relearn(t);
    }
    return 1;
}

/* ------------------------------------------------------------------ */
/* Source-filter stage (STFT 1024 / hop 256, sqrt-Hann, OLA).          */
/* Works on the band-split output of the stretchers and adds what a    */
/* pitch/formant shifter cannot do on its own:                         */
/*  - non-uniform (Fant / Peterson-Barney) formant warp: the female /  */
/*    male formant ratio depends on frequency (F2 of front vowels      */
/*    moves most, back-vowel F2 least); applied as a residual envelope */
/*    warp on top of RubberBand's uniform formant scale                */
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
    double formant;   /* uniform ratio already applied by RubberBand */
    double warp;      /* 0..1.5 non-uniformity */
    double light;     /* 0..1 */
    double h1_target; /* dB */
    double breath;    /* 0..1 */
    double fric;      /* ratio */
    double min_rms;   /* frames below this are left untouched */
    int adapt_light;  /* 1 = adapt H1-H2 via EMA, 0 = fixed shift from light slider */
    int voice_mode;   /* MODE_FEM boosts H1; MODE_MASC attenuates H1 (heavier vocal weight) */
} SFCtl;

typedef struct {
    double win[SF_N];
    double hist[SF_N];
    double newbuf[SF_HOP];
    int fill;
    double ola[SF_N], nola[SF_N];
    double gs[SF_NB];
    double rtab[SF_NB], ftab[SF_NB];
    double tab_formant, tab_warp, tab_fric;
    double h12_ema;
    double phase, mod_f0, mod_amp;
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

static void sf_init(SFStage *s) {
    memset(s, 0, sizeof(*s));
    for (int n = 0; n < SF_N; n++) s->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / SF_N)); /* periodic sqrt-Hann */
    s->rng = 0x9E3779B9u;
    s->h12_ema = 10.0;
    s->tab_formant = s->tab_warp = s->tab_fric = -1.0;
    for (int k = 0; k < SF_NB; k++) s->rtab[k] = s->ftab[k] = k;
}

static void sf_tables(SFStage *s, const SFCtl *c) {
    if (fabs(c->formant - s->tab_formant) < 1e-4 && fabs(c->warp - s->tab_warp) < 1e-4 &&
        fabs(c->fric - s->tab_fric) < 1e-4)
        return;
    const double Fu = c->formant;
    for (int k = 0; k < SF_NB; k++) {
        double f = (double)k * SAMPLE_RATE / SF_N;
        /* desired total warp w(f): uniform Fu modulated by Peterson & Barney frequency shape */
        double w;
        if (Fu >= 1.0) {
            double shape = (pb_ratio(f) - 1.0) / (PB_MEAN - 1.0);
            w = 1.0 + (Fu - 1.0) * (1.0 + c->warp * (shape - 1.0));
        } else {
            /* log-domain inverse for masculinization: front-vowel F2 drops most, back-vowel F2 least */
            double shape_log = log(pb_ratio(f)) / log(PB_MEAN);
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
    const int qlo = SAMPLE_RATE / 450, qhi = SAMPLE_RATE / 96;
    int qb = qlo;
    for (int q = qlo + 1; q <= qhi; q++)
        if (cep[q] > cep[qb]) qb = q;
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
                /* measure H1-H2 on the actual (shifted) output */
                double h1 = -1e9, h2 = -1e9;
                for (int k = (int)(bf * 0.8); k <= (int)(bf * 1.2) + 1 && k < SF_NB; k++) h1 = fmax(h1, logm[k]);
                for (int k = (int)(bf * 1.8); k <= (int)(bf * 2.2) + 1 && k < SF_NB; k++) h2 = fmax(h2, logm[k]);
                double h12 = 8.6859 * (h1 - h2);
                if (h12 > -30.0 && h12 < 40.0) s->h12_ema += 0.03 * (h12 - s->h12_ema);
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
        }
    } else if (s->fricative && fabs(c->fric - 1.0) > 0.0005) {
        for (int k = 1; k < SF_NB; k++) G[k] += interp_bin(env, s->ftab[k]) - env[k];
    }
    const double gmax = 10.0 / 8.6859;
    for (int k = 0; k < SF_NB; k++) {
        double g = clampd(G[k], -gmax, gmax);
        s->gs[k] = 0.35 * s->gs[k] + 0.65 * g; /* light temporal smoothing: no musical noise */
    }

    /* ---- apply and resynthesise ---- */
    static double X_hf_pow[SF_NB];
    for (int k = 0; k < SF_NB; k++) {
        double g = exp(s->gs[k]);
        X[k].re *= g;
        X[k].im *= g;
        X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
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
    for (int i = 0; i < BLOCK_SIZE; i++) {
        s->newbuf[s->fill++] = in[i];
        if (s->fill < SF_HOP) continue;
        s->fill = 0;
        memmove(s->hist, s->hist + SF_HOP, sizeof(double) * (SF_N - SF_HOP));
        memcpy(s->hist + SF_N - SF_HOP, s->newbuf, sizeof(double) * SF_HOP);
        sf_frame(s, c);
        for (int j = 0; j < SF_HOP; j++) {
            /* pulse-synchronous modulation: aspiration is strongest in the open phase */
            double m = 0.25 + 0.75 * 0.5 * (1.0 + cos(s->phase));
            if (s->mod_f0 > 0.0) {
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
        int8_t bp[PS_NC];
    } hist[PS_HIST];
    int lag;
    float f0c[PS_FRING];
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
    float last_f0;
    long voiced_frames, frames;
} Psola;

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

static inline double ps_interp(const Psola *s, double t) {
    int64_t i = (int64_t)floor(t);
    double f = t - (double)i;
    double xm1 = ps_x(s, i - 1), x0 = ps_x(s, i), x1 = ps_x(s, i + 1), x2 = ps_x(s, i + 2);
    double c1 = 0.5 * (x1 - xm1);
    double c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    double c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    return ((c3 * f + c2) * f + c1) * f + x0;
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

    float cf[PS_NC];
    double cs[PS_NC];
    int nc = 1;
    cf[0] = 0.0f;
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
        s->hist[h].bp[j] = bp[j];
    }
    s->n_fr++;
    if (k >= s->lag) {
        int j = am;
        for (int64_t q = k; q > k - s->lag; q--) j = s->hist[q % PS_HIST].bp[j];
        float f = s->hist[(k - s->lag) % PS_HIST].f[j];
        s->f0c[(k - s->lag) % PS_FRING] = f;
        s->n_com = k - s->lag + 1;
        s->last_f0 = f;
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
            /* same position in the glottal cycle as the previous mark */
            double rn = 0.0;
            for (int j = -L; j < L; j++) rn += (double)ps_x(s, pr + j) * ps_x(s, pr + j);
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
        double rho = 1.0;
        if (mk->voiced) {
            double cst = 0.0;
            if (c->inton_on && mk->f0 > 0.0f) {
                double dev = clampd(12.0 * (log2((double)mk->f0) - c->est_log2), -8.0, 8.0);
                double kk = c->intonation - 1.0;
                if (c->voice_mode == MODE_MASC && c->intonation < 1.0)
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.5 * kk * dev), -4.0, 4.0);
                else
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.3 * kk * dev), -4.0, 4.0);
            }
            s->contour_sm += 0.35 * (cst - s->contour_sm);
            rho = pow(2.0, (c->st + s->contour_sm) / 12.0);
        } else {
            s->contour_sm *= 0.9;
        }
        const double Tin = mk->T, Tout = Tin / rho;
        const double L = fmax(Tin / F, Tout);
        if (mk->pos + F * L + 4.0 >= (double)s->n_in) break;
        /* unity grain gain: overlapping grains of real speech add up roughly in power, which keeps
         * the level within ~0.5 dB of the input (measured; matches Praat's PSOLA) */
        const double g = 1.0;
        int64_t k0 = (int64_t)ceil(s->ts - L), k1 = (int64_t)floor(s->ts + L);
        if (k0 < s->n_emit) k0 = s->n_emit;
        for (int64_t kk = k0; kk <= k1; kk++) {
            double u = (double)kk - s->ts;
            double w = 0.5 + 0.5 * cos(M_PI * u / L);
            s->y[kk & PS_MASK] += (float)(g * w * ps_interp(s, mk->pos + F * u));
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
enum { BK_RB = 0, BK_PSOLA = 1 };

typedef struct {
    RubberBandState rbA, rbB;
    unsigned delayA, delayB, discA, discB;
    Fifo fa, fb, dry;
    FlagFifo flags;
    unsigned latency; /* samples from input to output (DSP part) */

    Biquad hpf1, hpf2, xlpA1, xlpA2, xhpB1, xhpB2;
    Biquad contour, body, pres, sib, air;
    PitchTracker pt;
    TimbreTracker tt;
    int tt_tick;
    double formant_cur, contour_formant;

    /* adaptive noise floor (auto gate) */
    float nf_hist[750];
    int nf_pos, nf_n, nf_tick;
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
    double sm_in, sm_makeup, sm_wet, byp, hf_blend, lo_blend;
    double cur_st, applied_st, applied_formant;
    int was_ready, fast_slew, last_voice_mode;
    double contour_st; /* per-block intonation expansion term */

    SFStage sf;
    double dl_dry[SF_LAT], dl_gate[SF_LAT];
    int dl_pos;

    double m_in_sq, m_out_sq, m_peak;
    int m_blocks;

    /* speech backend (PSOLA) + backend switching */
    Psola ps;
    int backend;
    unsigned lat_active, lat_rb;
    int sw_phase, sw_hold;
    double sw_gain;
} Engine;

static float rb_buf[8192];

static void rb_drain(RubberBandState rb, unsigned delay, unsigned *disc, Fifo *f, int push) {
    float *op[1] = {rb_buf};
    int av;
    while ((av = rubberband_available(rb)) > 0) {
        unsigned got = rubberband_retrieve(rb, op, (unsigned)(av > 8192 ? 8192 : av));
        for (unsigned i = 0; i < got; i++) {
            if (*disc < delay) {
                (*disc)++;
                continue;
            }
            if (push) fifo_push(f, rb_buf[i]);
        }
    }
}

static unsigned rb_drain_count(RubberBandState rb, unsigned delay, unsigned *disc) {
    float *op[1] = {rb_buf};
    unsigned n = 0;
    int av;
    while ((av = rubberband_available(rb)) > 0) {
        unsigned got = rubberband_retrieve(rb, op, (unsigned)(av > 8192 ? 8192 : av));
        for (unsigned i = 0; i < got; i++) {
            if (*disc < delay) (*disc)++;
            else n++;
        }
    }
    return n;
}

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
    /* blend in the measurement as confidence grows (~5 s of voiced speech for full weight) */
    double w = clampd(e->tt.frames / 250.0, 0.0, 1.0);
    if (p->voice_mode == MODE_MASC) {
        double mult = pow(2.0, w * (log2(REF_FEMALE_GM) - e->tt.est_log2));
        mult = clampd(mult, 0.85, 1.25);
        double f = p->formant * mult;
        /* never shift an already-male voice upward, and avoid hollow/giant over-shifting below ~0.79x */
        if (p->formant <= 1.0) f = clampd(f, fmin(0.79, p->formant), 1.0);
        return f;
    }
    double mult = pow(2.0, w * (log2(REF_MALE_GM) - e->tt.est_log2));
    /* conservative range: mainly avoids over-shifting voices that are already bright/feminine,
     * and adds only a little extra for very deep voices */
    mult = clampd(mult, 0.80, 1.15);
    double f = p->formant * mult;
    /* never make a voice more masculine, and never push the resonances far beyond natural female/male
     * ratios (~1.15-1.20): over-shifted formants read as a child / "small person" */
    if (p->formant >= 1.0) f = clampd(f, 1.0, fmax(1.25, p->formant));
    return f;
}

static void engine_update_filters(Engine *e, const Params *p) {
    const double q = M_SQRT1_2;
    bq_lowpass(&e->xlpA1, p->crossover, q);
    bq_lowpass(&e->xlpA2, p->crossover, q);
    bq_highpass(&e->xhpB1, p->crossover, q);
    bq_highpass(&e->xhpB2, p->crossover, q);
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

static void engine_apply_rb(Engine *e) {
    double total = e->cur_st + e->contour_st;
    double ps = pow(2.0, total / 12.0);
    /* R3 formant scale is relative to the pitch-shifted envelope (measured):
     * absolute formant ratio F  ->  formant_scale = F / pitch_scale. */
    rubberband_set_pitch_scale(e->rbA, ps);
    rubberband_set_formant_scale(e->rbA, e->formant_cur / ps);
    rubberband_set_pitch_scale(e->rbB, ps);
    rubberband_set_formant_scale(e->rbB, 1.0 / ps); /* keep high-band envelope (sibilants) natural */
    e->applied_st = total;
    e->applied_formant = e->formant_cur;
}

/* Prime both stretchers with silence and align their outputs (CUSHION samples of jitter
 * headroom). Returns the dry-path delay that matches the RubberBand path. */
static unsigned rb_prime(Engine *e) {
    static float zeros[BLOCK_SIZE];
    const float *zp[1] = {zeros};
    memset(&e->fa, 0, sizeof(e->fa));
    memset(&e->fb, 0, sizeof(e->fb));
    e->discA = e->discB = 0;
    unsigned pad = rubberband_get_preferred_start_pad(e->rbA);
    unsigned padB = rubberband_get_preferred_start_pad(e->rbB);
    if (padB > pad) pad = padB;
    for (unsigned left = pad; left > 0;) {
        unsigned n = left > BLOCK_SIZE ? BLOCK_SIZE : left;
        rubberband_process(e->rbA, zp, n, 0);
        rubberband_process(e->rbB, zp, n, 0);
        left -= n;
    }
    /* pre-roll silence until both stretchers emit a full block per block */
    unsigned P = 0, OA = 0, OB = 0;
    int steady = 0;
    for (int k = 0; k < 64 && steady < 3; k++) {
        rubberband_process(e->rbA, zp, BLOCK_SIZE, 0);
        rubberband_process(e->rbB, zp, BLOCK_SIZE, 0);
        P += BLOCK_SIZE;
        unsigned a = rb_drain_count(e->rbA, e->delayA, &e->discA);
        unsigned b = rb_drain_count(e->rbB, e->delayB, &e->discB);
        OA += a;
        OB += b;
        steady = (a == BLOCK_SIZE && b == BLOCK_SIZE) ? steady + 1 : 0;
    }
    /* common read index s0 = min(OA, OB) - CUSHION; both streams pop s0, s0+1, ... in lockstep */
    unsigned omin = OA < OB ? OA : OB;
    for (unsigned i = 0; i < CUSHION + (OA - omin); i++) fifo_push(&e->fa, 0.0f);
    for (unsigned i = 0; i < CUSHION + (OB - omin); i++) fifo_push(&e->fb, 0.0f);
    return P - omin + CUSHION;
}

static unsigned rb_restart(Engine *e) {
    rubberband_reset(e->rbA);
    rubberband_reset(e->rbB);
    engine_apply_rb(e);
    return rb_prime(e);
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

static int engine_init(Engine *e, int low_latency, double f0_init, double timbre_init) {
    memset(e, 0, sizeof(*e));
    int opts = RubberBandOptionProcessRealTime | RubberBandOptionEngineFiner | RubberBandOptionFormantPreserved |
               RubberBandOptionPitchHighConsistency | RubberBandOptionThreadingNever |
               (low_latency ? RubberBandOptionWindowShort : RubberBandOptionWindowStandard);

    Params p;
    pthread_mutex_lock(&g_lock);
    p = g_p;
    pthread_mutex_unlock(&g_lock);

    pt_init(&e->pt, f0_init);
    tt_init(&e->tt, timbre_init);
    e->formant_cur = formant_target(e, &p);
    e->noise_db = -70.0;
    e->gate_thr_db = p.gate_db;
    e->lvl_gain_db = 0.0;
    e->lvl_sm = 1.0;
    e->was_ready = e->pt.ready;
    e->cur_st = (p.pitch_mode == PITCH_OFF) ? 0.0 : target_shift_st(e, &p);
    if (p.pitch_mode == PITCH_AUTO && !e->pt.ready) e->cur_st = 0.0;
    double ps = pow(2.0, e->cur_st / 12.0);

    e->rbA = rubberband_new(SAMPLE_RATE, 1, opts, 1.0, ps);
    e->rbB = rubberband_new(SAMPLE_RATE, 1, opts, 1.0, ps);
    if (!e->rbA || !e->rbB) {
        if (e->rbA) rubberband_delete(e->rbA);
        if (e->rbB) rubberband_delete(e->rbB);
        e->rbA = e->rbB = NULL;
        return -1;
    }
    rubberband_set_max_process_size(e->rbA, BLOCK_SIZE);
    rubberband_set_max_process_size(e->rbB, BLOCK_SIZE);
    engine_apply_rb(e);

    e->delayA = rubberband_get_start_delay(e->rbA);
    e->delayB = rubberband_get_start_delay(e->rbB);
    e->lat_rb = rb_prime(e);
    ps_init(&e->ps, low_latency);
    e->backend = (p.pitch_mode == PITCH_OFF) ? BK_RB : BK_PSOLA;
    e->lat_active = (e->backend == BK_RB) ? e->lat_rb : (unsigned)e->ps.lat;
    for (unsigned i = 0; i < e->lat_active; i++) {
        fifo_push(&e->dry, 0.0f);
        e->flags.d[(e->flags.head + e->flags.count) & FIFO_MASK] = 0;
        e->flags.count++;
    }
    e->latency = e->lat_active + SF_LAT; /* + source-filter stage */
    e->sw_gain = 1.0;
    fft_init();
    sf_init(&e->sf);
    e->sf.h12_ema = (p.voice_mode == MODE_MASC) ? 6.0 : 10.0;
    e->last_voice_mode = p.voice_mode;

    bq_highpass(&e->hpf1, 80.0, 0.5412); /* 4th-order Butterworth: rejects 50/60 Hz mains hum */
    bq_highpass(&e->hpf2, 80.0, 1.3066);
    engine_update_filters(e, &p);
    e->gate_gain = 0.0;
    e->sm_in = pow(10.0, p.input_gain_db / 20.0);
    e->sm_makeup = pow(10.0, p.makeup_db / 20.0);
    e->sm_wet = p.wet;
    e->byp = p.bypass ? 1.0 : 0.0;
    e->hf_blend = (fabs(e->cur_st) < 0.01) ? 0.0 : 1.0;
    e->lo_blend = (fabs(e->cur_st) < 0.01 && fabs(e->formant_cur - 1.0) < 0.003) ? 0.0 : 1.0;
    e->applied_st = e->cur_st;
    return 0;
}

static void engine_free(Engine *e) {
    if (e->rbA) rubberband_delete(e->rbA);
    if (e->rbB) rubberband_delete(e->rbB);
    e->rbA = e->rbB = NULL;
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
        e->sf.h12_ema = (p.voice_mode == MODE_MASC) ? 6.0 : 10.0;
        e->formant_cur = formant_target(e, &p);
        e->fast_slew = SAMPLE_RATE / BLOCK_SIZE;
        engine_update_filters(e, &p);
    }
    if (dirty) engine_update_filters(e, &p);

    pthread_mutex_lock(&g_lock);
    int relearn = g_relearn;
    g_relearn = 0;
    pthread_mutex_unlock(&g_lock);
    if (relearn || (e->pt.speaker_changed && (p.auto_formant || p.pitch_mode == PITCH_AUTO))) {
        /* new speaker: learn pitch and timbre again */
        pt_reset(&e->pt);
        if (relearn) tt_reset(&e->tt);
        else tt_relearn(&e->tt); /* automatic switch: keep previous estimate until new one is ready */
        e->sf.h12_ema = (p.voice_mode == MODE_MASC) ? 6.0 : 10.0;
    }
    e->pt.speaker_changed = 0;

    /* ---- backend: PSOLA for speech, RubberBand for singing (pitch off). A switch fades the
     * output out, swaps the path and re-aligns the dry/gate delay, then fades back in. ---- */
    const int want = (p.pitch_mode == PITCH_OFF) ? BK_RB : BK_PSOLA;
    if (e->sw_phase == 0 && want != e->backend) {
        e->sw_phase = 1;
    } else if (e->sw_phase == 1 && e->sw_gain <= 1e-9) {
        if (want != e->backend) {
            e->backend = want;
            if (want == BK_RB) { /* singing: no pitch shift; prime at the final pitch scale */
                e->cur_st = 0.0;
                e->contour_st = 0.0;
            }
            unsigned lat = (want == BK_RB) ? rb_restart(e) : (unsigned)e->ps.lat;
            fifo_set_delay(&e->dry, lat);
            flags_set_delay(&e->flags, lat, &e->win_sum);
            e->lat_active = lat;
            e->latency = lat + SF_LAT;
        }
        e->sw_phase = 2;
        e->sw_hold = SF_LAT + 256;
    }

    /* ---- timbre (formant) target, slew-limited ---- */
    double ftgt = formant_target(e, &p);
    const double fstep = 0.08 * BLOCK_SIZE / SAMPLE_RATE; /* 0.08 ratio / s */
    double fd = clampd(ftgt - e->formant_cur, -fstep, fstep);
    if (!p.auto_formant) fd = ftgt - e->formant_cur; /* manual slider: follow immediately */
    e->formant_cur += fd;
    if (fabs(e->formant_cur - e->contour_formant) > 0.01) engine_update_filters(e, &p);

    /* ---- pitch shift target, slew-limited (keeps intonation, avoids jumps) ---- */
    if (e->pt.ready && !e->was_ready) e->fast_slew = SAMPLE_RATE / BLOCK_SIZE; /* 1 s quick settle */
    e->was_ready = e->pt.ready;
    double tgt = target_shift_st(e, &p);
    const double rate = e->fast_slew > 0 ? 24.0 : 4.0; /* semitones / s */
    if (e->fast_slew > 0) e->fast_slew--;
    const double max_step = rate * BLOCK_SIZE / SAMPLE_RATE;
    double diff = tgt - e->cur_st;
    if (diff > max_step) diff = max_step;
    if (diff < -max_step) diff = -max_step;
    e->cur_st += diff;
    if (fabs(e->cur_st - tgt) < 1e-6) e->cur_st = tgt;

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
        if (fabs(total_st - e->applied_st) > 0.02 || fabs(e->formant_cur - e->applied_formant) > 0.0015 ||
            (total_st != e->applied_st && e->contour_st == 0.0 && e->cur_st == tgt) ||
            (e->formant_cur != e->applied_formant && e->formant_cur == ftgt))
            engine_apply_rb(e);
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
        double m = bq_run(&e->hpf2, bq_run(&e->hpf1, in[i] * e->sm_in));
        mono[i] = (float)m;
        e->m_in_sq += m * m;
        blk_sq += m * m;
        pt_feed(&e->pt, m);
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
    pt_analyze(&e->pt, e->det_open ? fmax(open_thr * 0.5, 0.0015) : 1e9, p.pitch_mode != PITCH_AUTO);
    /* formant analysis every 2nd block on clearly voiced, gate-open audio (when adapting) */
    if (++e->tt_tick >= 2) {
        e->tt_tick = 0;
        if (p.auto_formant && e->pt.f0_now > 0.0 && e->det_open) tt_analyze(&e->tt, e->pt.f0_now);
    }

    /* noise floor: 10th percentile of block levels over the last ~8 s */
    e->nf_hist[e->nf_pos] = (float)(10.0 * log10(blk_sq / BLOCK_SIZE + 1e-12));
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

    if (e->backend == BK_RB) {
        const float *ip[1] = {mono};
        rubberband_process(e->rbA, ip, BLOCK_SIZE, 0);
        rubberband_process(e->rbB, ip, BLOCK_SIZE, 0);
        rb_drain(e->rbA, e->delayA, &e->discA, &e->fa, 1);
        rb_drain(e->rbB, e->delayB, &e->discB, &e->fb, 1);
        /* keep latency from creeping if a stretcher ever over-produces */
        while (e->fa.count > CUSHION + 2048) fifo_pop(&e->fa);
        while (e->fb.count > CUSHION + 2048) fifo_pop(&e->fb);
    }

    /* ---- output stage ---- */
    const double tgt_mk = pow(10.0, p.makeup_db / 20.0);
    /* identity bypass: when no pitch shift is applied the highs come straight from the input, and
     * when additionally no timbre change is applied the lows do too (already-female voices pass
     * through untouched by the phase vocoder) */
    const double hf_tgt = (fabs(e->applied_st) < 0.01) ? 0.0 : 1.0;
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

    /* pass 1: band split + look-ahead gate (aligned with the dry signal) */
    static double vbs[BLOCK_SIZE], vsf[BLOCK_SIZE], dryb[BLOCK_SIZE], gateb[BLOCK_SIZE];
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double a = 0.0, b = 0.0;
        if (e->backend == BK_RB) {
            a = fifo_pop(&e->fa);
            b = fifo_pop(&e->fb);
        }
        double dry = fifo_pop(&e->dry);

        /* look-ahead window over detector flags [k, k + GATE_LOOKAHEAD] */
        FlagFifo *f = &e->flags;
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

        /* band split: formant-shifted lows + natural highs (pitch-matched when shifting) */
        e->hf_blend += 0.003 * (hf_tgt - e->hf_blend);
        e->lo_blend += 0.003 * (lo_tgt - e->lo_blend);
        if (e->backend == BK_PSOLA) {
            /* PSOLA: full band (formants and fricatives move together, like Praat's change gender) */
            vbs[i] = e->lo_blend * psout[i] + (1.0 - e->lo_blend) * dry;
        } else {
            double hi_src = e->hf_blend * b + (1.0 - e->hf_blend) * dry;
            double lo_src = e->lo_blend * a + (1.0 - e->lo_blend) * dry;
            double lo = bq_run(&e->xlpA2, bq_run(&e->xlpA1, lo_src));
            double hi = bq_run(&e->xhpB2, bq_run(&e->xhpB1, hi_src));
            vbs[i] = lo + hi;
        }

        /* delay dry and gate by the source-filter stage latency */
        dryb[i] = e->dl_dry[e->dl_pos];
        gateb[i] = e->dl_gate[e->dl_pos];
        e->dl_dry[e->dl_pos] = dry;
        e->dl_gate[e->dl_pos] = e->gate_gain;
        e->dl_pos = (e->dl_pos + 1) % SF_LAT;
    }

    /* source-filter stage: non-uniform formant warp, vocal weight, breath, fricatives */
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
    };
    sf_process(&e->sf, vbs, vsf, &sc);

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
            e->sw_gain = fmax(0.0, e->sw_gain - 1.0 / BLOCK_SIZE);
        } else if (e->sw_phase == 2) {
            e->sw_gain = 0.0;
            if (--e->sw_hold <= 0) e->sw_phase = 3;
        } else if (e->sw_phase == 3) {
            e->sw_gain += 1.0 / BLOCK_SIZE;
            if (e->sw_gain >= 1.0) {
                e->sw_gain = 1.0;
                e->sw_phase = 0;
            }
        }
        y *= e->sw_gain;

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
    if (p.auto_level && e->lvl_n >= BLOCK_SIZE / 2 && e->ps.last_f0 > 0.0f) {
        double lvl = 10.0 * log10(e->lvl_acc / e->lvl_n + 1e-12);
        e->lvl_db = lvl;
        /* lvl is measured before the leveller gain, so steer the gain toward the gain that would put
         * this block at -20 dBFS (the old version integrated the raw error and always ran into a limit) */
        double err = (-20.0 - lvl) - e->lvl_gain_db;
        e->lvl_gain_db += clampd(0.08 * err, -0.021, 0.021);
        e->lvl_gain_db = clampd(e->lvl_gain_db, -6.0, 12.0);
    }
    e->lvl_acc = 0.0;
    e->lvl_n = 0;
    e->m_blocks++;
}

static void engine_meter(Engine *e, FILE *fp) {
    if (e->m_blocks < 4) return;
    double n = (double)e->m_blocks * BLOCK_SIZE;
    double pitch_prog = e->pt.ready ? 1.0 : (double)e->pt.init_n / PT_INIT_N;
    double timbre_prog = e->tt.ready ? clampd(e->tt.frames / 250.0, 0.0, 1.0) : 0.0;
    fprintf(fp,
            "METER in=%.1f out=%.1f peak=%.1f gate=%.2f f0=%.1f f0est=%.1f st=%.2f pready=%d pprog=%.2f "
            "formant=%.3f timbre=%.0f tprog=%.2f gthr=%.1f noise=%.1f lvl=%.1f ct=%.2f h1=%.1f lat=%.0f bk=%d\n",
            10.0 * log10(e->m_in_sq / n + 1e-12), 10.0 * log10(e->m_out_sq / n + 1e-12),
            20.0 * log10(e->m_peak + 1e-9), e->gate_gain, (double)e->ps.last_f0,
            e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0, e->cur_st, e->pt.ready, pitch_prog, e->formant_cur,
            e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0, timbre_prog, e->gate_thr_db, e->noise_db,
            e->lvl_gain_db, e->contour_st, e->sf.h1_boost_db,
            1000.0 * (e->latency + 3 * BLOCK_SIZE) / SAMPLE_RATE, e->backend);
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

static int run_offline(const char *inp, const char *outp, int low_latency, double f0_init, double timbre_init) {
    FILE *fi = fopen(inp, "rb"), *fo = fopen(outp, "wb");
    if (!fi || !fo) {
        fprintf(stderr, "ERROR cannot open offline files\n");
        if (fi) fclose(fi);
        if (fo) fclose(fo);
        return 1;
    }
    static Engine e;
    if (engine_init(&e, low_latency, f0_init, timbre_init) != 0) {
        fclose(fi);
        fclose(fo);
        return 1;
    }
    fprintf(stderr, "READY latency_ms=%.1f latency_samples=%u mode=%s\n", 1000.0 * e.latency / SAMPLE_RATE,
            e.latency, low_latency ? "short" : "standard");
    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    size_t n;
    long blocks = 0;
    while ((n = fread(in, sizeof(float), BLOCK_SIZE, fi)) > 0) {
        for (size_t i = n; i < BLOCK_SIZE; i++) in[i] = 0.0f;
        for (int k = 0; k < g_n_at; k++) /* scheduled parameter changes (tests) */
            if (!g_at[k].done && (double)blocks * BLOCK_SIZE / SAMPLE_RATE >= g_at[k].t) {
                apply_kv(g_at[k].kv);
                g_at[k].done = 1;
            }
        engine_process(&e, in, out);
        fwrite(out, sizeof(float), BLOCK_SIZE, fo);
        if (++blocks % 47 == 0) engine_meter(&e, stdout);
    }
    fprintf(stderr,
            "DONE underflows_a=%u underflows_b=%u underflows_dry=%u f0_est=%.1f shift_st=%.2f timbre=%.0f "
            "formant=%.3f noise=%.1f gthr=%.1f lvl=%.1f sf_voiced=%.3f sf_fric=%.3f h12=%.1f h1boost=%.1f "
            "ps_underflows=%u ps_voiced=%.3f backend=%s ps_lat=%d final_latency=%u\n",
            e.fa.underflows, e.fb.underflows, e.dry.underflows, e.pt.ready ? pow(2.0, e.pt.est_log2) : 0.0,
            e.cur_st, e.tt.ready ? pow(2.0, e.tt.est_log2) : 0.0, e.formant_cur, e.noise_db, e.gate_thr_db,
            e.lvl_gain_db, (double)e.sf.voiced_frames / (e.sf.frames + 1), (double)e.sf.fric_frames / (e.sf.frames + 1),
            e.sf.h12_ema, e.sf.h1_boost_db, e.ps.underflows, (double)e.ps.voiced_frames / (e.ps.frames + 1),
            e.backend == BK_PSOLA ? "psola" : "rubberband", e.ps.lat, e.latency);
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
    double f0_init = 0.0, timbre_init = 0.0;

    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--in") && i + 1 < argc) in_dev = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out_dev = argv[++i];
        else if (!strcmp(argv[i], "--mon") && i + 1 < argc) mon_dev = argv[++i];
        else if (!strcmp(argv[i], "--low-latency") && i + 1 < argc) low_latency = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--echo-cancel") && i + 1 < argc) echo_cancel = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--list-devices")) list_devs = 1;
        else if (!strcmp(argv[i], "--f0-init") && i + 1 < argc) f0_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--timbre-init") && i + 1 < argc) timbre_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--set") && i + 1 < argc) {
            if (apply_kv(argv[++i]) != 0) fprintf(stderr, "WARN bad --set '%s'\n", argv[i]);
        } else if (!strcmp(argv[i], "--offline") && i + 2 < argc) {
            off_in = argv[++i];
            off_out = argv[++i];
        } else if (!strcmp(argv[i], "--dump-f0") && i + 1 < argc) {
            g_f0dump = fopen(argv[++i], "w");
        } else if (!strcmp(argv[i], "--set-at") && i + 1 < argc && g_n_at < 32) { /* SECONDS:key=value */
            const char *a = argv[++i], *c = strchr(a, ':');
            if (c) {
                g_at[g_n_at].t = atof(a);
                g_at[g_n_at].kv = c + 1;
                g_n_at++;
            }
        }
    }
    if (off_in) return run_offline(off_in, off_out, low_latency, f0_init, timbre_init);
#ifdef _WIN32
    if (list_devs) return win_list_devices();
#else
    (void)list_devs;
    (void)echo_cancel;
#endif
    if (!in_dev || !out_dev) {
        fprintf(stderr, "Usage: %s --in <source> --out <sink> [--mon <sink>] [--low-latency 0|1] "
                        "[--echo-cancel 0|1] [--f0-init Hz] [--timbre-init Hz] [--set key=value ...]\n",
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

    static Engine e;
    if (engine_init(&e, low_latency, f0_init, timbre_init) != 0) {
        fprintf(stderr, "ERROR cannot create RubberBand stretchers\n");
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

    pthread_t th_in;
    pthread_create(&th_in, NULL, stdin_thread, NULL);

    double lat_ms = 1000.0 * (e.latency + 3 * BLOCK_SIZE) / SAMPLE_RATE + (has_loop ? 10.0 : 0.0);
    fprintf(stderr, "READY latency_ms=%.0f mode=%s aec=%d\n", lat_ms, low_latency ? "short" : "standard", has_loop);
    fflush(stderr);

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
            while ((rn = wring_pop_nb(&g_aec_ref, ref, BLOCK_SIZE)) > 0) aec_render(aec, ref, (int)rn);
            aec_process(aec, in, BLOCK_SIZE);
        }
#else
        (void)ref;
#endif
        engine_process(&e, in, out);
        wring_push(&g_out_ring, out, BLOCK_SIZE, BLOCK_SIZE * 6);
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
    pthread_join(th_in, NULL);
    wav_stop();
    if (has_loop) ma_device_uninit(&dev_loop);
#ifdef N3K0_HAVE_AEC
    if (aec) aec_free(aec);
#endif
    if (has_mon) ma_device_uninit(&dev_mon);
    ma_device_uninit(&dev_out);
    ma_device_uninit(&dev_in);
    engine_free(&e);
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

    if (load_pulse_simple() != 0) return 1;

    const pa_sample_spec ss_in = {PA_SAMPLE_FLOAT32LE, SAMPLE_RATE, 1};
    const pa_sample_spec ss_out = {PA_SAMPLE_FLOAT32LE, SAMPLE_RATE, 2};
    const pa_buffer_attr rec_attr = {(uint32_t)-1, (uint32_t)-1, (uint32_t)-1, (uint32_t)-1,
                                     BLOCK_SIZE * sizeof(float)};
    const pa_buffer_attr play_attr = {(uint32_t)-1, BLOCK_SIZE * 2 * sizeof(float) * 2, (uint32_t)-1, (uint32_t)-1,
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
    if (engine_init(&e, low_latency, f0_init, timbre_init) != 0) {
        fprintf(stderr, "ERROR cannot create RubberBand stretchers\n");
        p_pa_simple_free(pa_in);
        p_pa_simple_free(pa_out);
        return 4;
    }

    pthread_t th_in, th_mon;
    pthread_create(&th_in, NULL, stdin_thread, NULL);
    pthread_create(&th_mon, NULL, monitor_thread, NULL);

    /* end-to-end estimate: DSP + capture fragment + playback target */
    double lat_ms = 1000.0 * (e.latency + BLOCK_SIZE + 2 * BLOCK_SIZE) / SAMPLE_RATE;
    fprintf(stderr, "READY latency_ms=%.0f mode=%s\n", lat_ms, low_latency ? "short" : "standard");
    fflush(stderr);

    float in[BLOCK_SIZE], out[BLOCK_SIZE], st[BLOCK_SIZE * 2];
    int rc = 0;
    while (g_running) {
        if (p_pa_simple_read(pa_in, in, sizeof(in), &err) < 0) {
            fprintf(stderr, "ERROR microphone read failed: %s\n", pa_err(err));
            rc = 5;
            break;
        }
        engine_process(&e, in, out);
        for (int i = 0; i < BLOCK_SIZE; i++) st[2 * i] = st[2 * i + 1] = out[i];
        if (p_pa_simple_write(pa_out, st, sizeof(st), &err) < 0) {
            fprintf(stderr, "ERROR virtual output write failed: %s\n", pa_err(err));
            rc = 6;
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
    pthread_join(th_mon, NULL);
    pthread_join(th_in, NULL);
    engine_free(&e);
    p_pa_simple_free(pa_in);
    p_pa_simple_free(pa_out);
    return rc;
#endif
}
