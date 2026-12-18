/*
 * N3K0 Live Voice Changer - realtime DSP engine
 *
 * Signal flow (mono, 48 kHz, 512-sample blocks):
 *
 *   mic -> input gain -> 85 Hz HPF -+-> pitch tracker (YIN @ 12 kHz)  -> auto pitch (speaker-adaptive)
 *                                   +-> timbre tracker (LPC @ 16 kHz) -> auto formant ratio (speaker-adaptive)
 *                                   +-> noise-floor tracker            -> auto gate threshold
 *                                   +-> RubberBand A (pitch p, formants F)  -> low band  (< crossover)
 *                                   +-> RubberBand B (pitch p, formants kept) -> high band (> crossover)
 *                                   +-> delayed dry  (used for high band when pitch is off, bypass, wet/dry)
 *   bands -> LR4 sum -> tone EQ -> soft optical compressor -> leveller -> look-ahead expander/gate
 *         -> wet/dry + bypass -> -0.5 dBFS soft limiter -> virtual sink (+ optional monitor)
 *
 * Control protocol on stdin (one command per line):
 *   set <key> <value>
 *   quit
 * Telemetry on stdout (key=value pairs):
 *   METER in= out= peak= gate= f0= f0est= st= pready= pprog= formant= timbre= tprog= gthr= noise= lvl=
 * Status on stderr:
 *   READY latency_ms=<ms> mode=<standard|short>     WARN <msg>     ERROR <msg>
 *
 * Offline test mode (mono float32 raw files @ 48 kHz):
 *   voicechanger_engine --offline in.f32 out.f32 [--set key=value ...]
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <math.h>
#include <poll.h>
#include <pthread.h>
#include <rubberband/rubberband-c.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <time.h>
#include <unistd.h>

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

#define SAMPLE_RATE 48000
#define BLOCK_SIZE 512
#define FIFO_CAP 32768 /* power of two */
#define FIFO_MASK (FIFO_CAP - 1)
#define MON_RING_CAP 16384
#define CUSHION 256          /* jitter cushion for RubberBand output (5.3 ms) */
#define GATE_LOOKAHEAD 480   /* 10 ms */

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

typedef struct {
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
} Params;

static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static Params g_p = {
    .formant = 1.13,
    .pitch_mode = PITCH_AUTO,
    .pitch_st = 5.0,
    .target_hz = 190.0,
    .max_st = 7.0,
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
    .mon_gain_db = -6.0,
    .bypass = 0,
    .mon_enable = 0,
    .auto_formant = 1,
    .auto_gate = 1,
    .auto_level = 1,
};
static int g_dirty = 1;
static int g_relearn = 0;
static volatile sig_atomic_t g_running = 1;

static double clampd(double v, double lo, double hi) { return v < lo ? lo : (v > hi ? hi : v); }

static void apply_param(const char *key, double v) {
    pthread_mutex_lock(&g_lock);
    Params *p = &g_p;
    if (!strcmp(key, "formant")) p->formant = clampd(v, 0.7, 1.5);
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
    else if (!strcmp(key, "relearn")) g_relearn = 1;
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
/* Monitor (hear yourself) ring + thread                               */
/* ------------------------------------------------------------------ */
static struct {
    float buf[MON_RING_CAP];
    unsigned rpos, count;
    pthread_mutex_t lock;
    pthread_cond_t cond;
    char dev[256];
} g_mon = {.lock = PTHREAD_MUTEX_INITIALIZER, .cond = PTHREAD_COND_INITIALIZER};

static void wake_all(void) {
    pthread_mutex_lock(&g_mon.lock);
    pthread_cond_broadcast(&g_mon.cond);
    pthread_mutex_unlock(&g_mon.lock);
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

/* ------------------------------------------------------------------ */
/* Control thread (stdin). Uses raw read() so buffered lines are never */
/* stranded behind poll() (stdio buffering bug in the old version).    */
/* ------------------------------------------------------------------ */
static void handle_line(char *line) {
    char cmd[32], key[64];
    double v;
    if (!strncmp(line, "quit", 4)) {
        g_running = 0;
        wake_all();
        return;
    }
    if (sscanf(line, "%31s %63s %lf", cmd, key, &v) == 3 && !strcmp(cmd, "set")) apply_param(key, v);
}

static void *stdin_thread(void *arg) {
    (void)arg;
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
}

/* ------------------------------------------------------------------ */
/* YIN pitch tracker on a 12 kHz decimated copy of the input           */
/* ------------------------------------------------------------------ */
#define PT_DECIM 4
#define PT_SR (SAMPLE_RATE / PT_DECIM)
#define PT_BUF 1024
#define PT_W 300
#define PT_MINLAG 22  /* ~545 Hz */
#define PT_MAXLAG 200 /* 60 Hz */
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
} PitchTracker;

static void pt_init(PitchTracker *t, double f0_init) {
    memset(t, 0, sizeof(*t));
    bq_lowpass_sr(&t->aa1, 2200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&t->aa2, 2200.0, 1.3066, SAMPLE_RATE);
    if (f0_init >= 60.0 && f0_init <= 500.0) {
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

static void pt_analyze(PitchTracker *t, double min_rms) {
    const int N = PT_W + PT_MAXLAG + 1;
    t->f0_now = 0.0;
    if (t->filled < (unsigned)N) return;
    float x[PT_W + PT_MAXLAG + 1];
    unsigned start = (t->wpos + PT_BUF - (unsigned)N) % PT_BUF;
    double e = 0.0;
    for (int i = 0; i < N; i++) {
        x[i] = t->buf[(start + (unsigned)i) % PT_BUF];
        if (i < PT_W) e += (double)x[i] * x[i];
    }
    if (sqrt(e / PT_W) < min_rms) return;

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
    if (f0 < 60.0 || f0 > 550.0) return;
    t->f0_now = f0;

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
    } else if (++t->outliers > 80) { /* consistently different voice -> relearn */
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
#define REF_MALE_GM 1250.0 /* geometric mean F1-F3 of an average adult male (Peterson & Barney) */

static double tt_cos[TT_NF][TT_P + 1], tt_sin[TT_NF][TT_P + 1];
static int tt_tables_ready = 0;

typedef struct {
    Biquad aa1, aa2;
    float buf[TT_BUF];
    unsigned wpos, filled, phase;
    double est_log2; /* log2(Hz) of the speaker's average formant geometric mean */
    int ready, init_n, outliers, frames;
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
static int tt_analyze(TimbreTracker *t) {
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
    for (int k = 1; k <= TT_P; k++) r[k] *= exp(-0.5 * pow(2.0 * M_PI * 40.0 * k / TT_SR, 2)); /* lag window */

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
    double F1 = 0, F2 = 0, F3 = 0;
    for (int i = 0; i < np; i++) {
        double f = pk[i];
        if (!F1) {
            if (f >= 250.0 && f <= 1000.0) F1 = f;
        } else if (!F2) {
            if (f >= F1 + 250.0 && f <= 2900.0) F2 = f;
        } else if (!F3) {
            if (f >= fmax(F2 + 250.0, 1600.0) && f <= 3900.0) F3 = f;
        }
    }
    if (!F1 || !F2 || !F3) return 0;
    double g = (log2(F1) + log2(F2) + log2(F3)) / 3.0;
    t->last_gm = pow(2.0, g);

    if (!t->ready) {
        t->init_vals[t->init_n++] = g;
        if (t->init_n >= TT_INIT_N) {
            qsort(t->init_vals, TT_INIT_N, sizeof(double), cmp_double);
            t->est_log2 = t->init_vals[TT_INIT_N / 2];
            t->ready = 1;
            t->frames = TT_INIT_N;
        }
        return 1;
    }
    if (fabs(g - t->est_log2) < 0.5) {
        /* ~6 s of voiced analysis frames: averages over many different vowels */
        const double alpha = 1.0 - exp(-(2.0 * BLOCK_SIZE / SAMPLE_RATE) / 6.0);
        t->est_log2 += alpha * (g - t->est_log2);
        if (t->frames < 100000) t->frames++;
        t->outliers = 0;
    } else if (++t->outliers > 150) {
        tt_reset(t);
    }
    return 1;
}

/* ------------------------------------------------------------------ */
/* Engine                                                              */
/* ------------------------------------------------------------------ */
typedef struct {
    RubberBandState rbA, rbB;
    unsigned delayA, delayB, discA, discB;
    Fifo fa, fb, dry;
    FlagFifo flags;
    unsigned latency; /* samples from input to output (DSP part) */

    Biquad hpf, xlpA1, xlpA2, xhpB1, xhpB2;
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
    double sm_in, sm_makeup, sm_wet, byp, hf_blend;
    double cur_st, applied_st, applied_formant;
    int was_ready, fast_slew;

    double m_in_sq, m_out_sq, m_peak;
    int m_blocks;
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
        return clampd(12.0 * (log2(p->target_hz) - e->pt.est_log2), 0.0, p->max_st);
    default:
        return 0.0;
    }
}

static double formant_target(const Engine *e, const Params *p) {
    if (!p->auto_formant || !e->tt.ready) return p->formant;
    /* blend in the measurement as confidence grows (~5 s of voiced speech for full weight) */
    double w = clampd(e->tt.frames / 250.0, 0.0, 1.0);
    double mult = pow(2.0, w * (log2(REF_MALE_GM) - e->tt.est_log2));
    /* conservative range: mainly avoids over-shifting voices that are already bright/feminine,
     * and adds only a little extra for very deep voices */
    mult = clampd(mult, 0.82, 1.06);
    double f = p->formant * mult;
    if (p->formant >= 1.0) f = clampd(f, 1.0, 1.35); /* never make a voice more masculine */
    return f;
}

static void engine_update_filters(Engine *e, const Params *p) {
    const double q = M_SQRT1_2;
    bq_lowpass(&e->xlpA1, p->crossover, q);
    bq_lowpass(&e->xlpA2, p->crossover, q);
    bq_highpass(&e->xhpB1, p->crossover, q);
    bq_highpass(&e->xhpB2, p->crossover, q);
    /* gentle anti-"honk" dip that scales with the formant shift amount */
    double amt = clampd(fabs(e->formant_cur - 1.0) / 0.10, 0.0, 1.5);
    bq_peak(&e->contour, 950.0, 0.9, -1.0 * amt);
    e->contour_formant = e->formant_cur;
    bq_lowshelf(&e->body, 180.0, 0.7, p->body_db);
    bq_peak(&e->pres, 3000.0, 1.0, p->pres_db);
    bq_peak(&e->sib, 7000.0, 1.5, p->sib_db);
    bq_highshelf(&e->air, 9500.0, 0.7, p->air_db);
}

static void engine_apply_rb(Engine *e) {
    double ps = pow(2.0, e->cur_st / 12.0);
    /* R3 formant scale is relative to the pitch-shifted envelope (measured):
     * absolute formant ratio F  ->  formant_scale = F / pitch_scale. */
    rubberband_set_pitch_scale(e->rbA, ps);
    rubberband_set_formant_scale(e->rbA, e->formant_cur / ps);
    rubberband_set_pitch_scale(e->rbB, ps);
    rubberband_set_formant_scale(e->rbB, 1.0 / ps); /* keep high-band envelope (sibilants) natural */
    e->applied_st = e->cur_st;
    e->applied_formant = e->formant_cur;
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
    if (!e->rbA || !e->rbB) return -1;
    rubberband_set_max_process_size(e->rbA, BLOCK_SIZE);
    rubberband_set_max_process_size(e->rbB, BLOCK_SIZE);
    engine_apply_rb(e);

    e->delayA = rubberband_get_start_delay(e->rbA);
    e->delayB = rubberband_get_start_delay(e->rbB);
    unsigned pad = rubberband_get_preferred_start_pad(e->rbA);
    unsigned padB = rubberband_get_preferred_start_pad(e->rbB);
    if (padB != pad) pad = pad > padB ? pad : padB;

    static float zeros[BLOCK_SIZE];
    const float *zp[1] = {zeros};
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
    /* Common read index s0 = min(OA, OB) - CUSHION. Each stream is pre-filled so that
     * all three pop sample index s0, s0+1, ... in lockstep. */
    unsigned omin = OA < OB ? OA : OB;
    for (unsigned i = 0; i < CUSHION + (OA - omin); i++) fifo_push(&e->fa, 0.0f);
    for (unsigned i = 0; i < CUSHION + (OB - omin); i++) fifo_push(&e->fb, 0.0f);
    unsigned dry_fill = P - omin + CUSHION;
    for (unsigned i = 0; i < dry_fill; i++) {
        fifo_push(&e->dry, 0.0f);
        e->flags.d[(e->flags.head + e->flags.count) & FIFO_MASK] = 0;
        e->flags.count++;
    }
    e->latency = dry_fill;

    bq_highpass(&e->hpf, 85.0, M_SQRT1_2);
    engine_update_filters(e, &p);
    e->gate_gain = 0.0;
    e->sm_in = pow(10.0, p.input_gain_db / 20.0);
    e->sm_makeup = pow(10.0, p.makeup_db / 20.0);
    e->sm_wet = p.wet;
    e->byp = p.bypass ? 1.0 : 0.0;
    e->hf_blend = (p.pitch_mode == PITCH_OFF && e->cur_st == 0.0) ? 0.0 : 1.0;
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
    if (dirty) engine_update_filters(e, &p);

    pthread_mutex_lock(&g_lock);
    int relearn = g_relearn;
    g_relearn = 0;
    pthread_mutex_unlock(&g_lock);
    if (relearn || e->pt.speaker_changed) { /* new speaker: learn pitch and timbre again */
        pt_reset(&e->pt);
        tt_reset(&e->tt);
        e->pt.speaker_changed = 0;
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
    if (fabs(e->cur_st - e->applied_st) > 0.005 || fabs(e->formant_cur - e->applied_formant) > 0.0015 ||
        (e->cur_st != e->applied_st && e->cur_st == tgt) ||
        (e->formant_cur != e->applied_formant && e->formant_cur == ftgt))
        engine_apply_rb(e);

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
        double m = bq_run(&e->hpf, in[i] * e->sm_in);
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
    pt_analyze(&e->pt, fmax(open_thr * 0.5, 0.0015));
    /* formant analysis every 2nd block on clearly voiced, gate-open audio */
    if (++e->tt_tick >= 2) {
        e->tt_tick = 0;
        if (e->pt.f0_now > 0.0 && e->det_open) tt_analyze(&e->tt);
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

    const float *ip[1] = {mono};
    rubberband_process(e->rbA, ip, BLOCK_SIZE, 0);
    rubberband_process(e->rbB, ip, BLOCK_SIZE, 0);
    rb_drain(e->rbA, e->delayA, &e->discA, &e->fa, 1);
    rb_drain(e->rbB, e->delayB, &e->discB, &e->fb, 1);
    /* keep latency from creeping if a stretcher ever over-produces */
    while (e->fa.count > CUSHION + 2048) fifo_pop(&e->fa);
    while (e->fb.count > CUSHION + 2048) fifo_pop(&e->fb);

    /* ---- output stage ---- */
    const double tgt_mk = pow(10.0, p.makeup_db / 20.0);
    const double hf_tgt = (p.pitch_mode == PITCH_OFF && e->cur_st == 0.0) ? 0.0 : 1.0;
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

    for (int i = 0; i < BLOCK_SIZE; i++) {
        double a = fifo_pop(&e->fa);
        double b = fifo_pop(&e->fb);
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
        double hi_src = e->hf_blend * b + (1.0 - e->hf_blend) * dry;
        double lo = bq_run(&e->xlpA2, bq_run(&e->xlpA1, a));
        double hi = bq_run(&e->xhpB2, bq_run(&e->xhpB1, hi_src));
        double v = lo + hi;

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
        if (e->gate_gain > 0.5) {
            e->lvl_acc += v * v;
            e->lvl_n++;
        }
        e->lvl_sm += 0.0005 * (lvl_target - e->lvl_sm);
        v *= e->lvl_sm;
        double y = e->sm_wet * v + (1.0 - e->sm_wet) * dry;
        y *= e->gate_gain;
        e->byp += 0.002 * ((p.bypass ? 1.0 : 0.0) - e->byp);
        y = (1.0 - e->byp) * y + e->byp * dry;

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
    if (p.auto_level && e->lvl_n >= BLOCK_SIZE / 2 && e->pt.f0_now > 0.0) {
        double lvl = 10.0 * log10(e->lvl_acc / e->lvl_n + 1e-12);
        e->lvl_db = lvl;
        double err = -20.0 - lvl;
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
            "formant=%.3f timbre=%.0f tprog=%.2f gthr=%.1f noise=%.1f lvl=%.1f\n",
            10.0 * log10(e->m_in_sq / n + 1e-12), 10.0 * log10(e->m_out_sq / n + 1e-12),
            20.0 * log10(e->m_peak + 1e-9), e->gate_gain, e->pt.f0_now,
            e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0, e->cur_st, e->pt.ready, pitch_prog, e->formant_cur,
            e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0, timbre_prog, e->gate_thr_db, e->noise_db,
            e->lvl_gain_db);
    fflush(fp);
    e->m_in_sq = e->m_out_sq = e->m_peak = 0.0;
    e->m_blocks = 0;
}

/* ------------------------------------------------------------------ */
/* Offline mode (testing)                                              */
/* ------------------------------------------------------------------ */
static int run_offline(const char *inp, const char *outp, int low_latency, double f0_init, double timbre_init) {
    FILE *fi = fopen(inp, "rb"), *fo = fopen(outp, "wb");
    if (!fi || !fo) {
        fprintf(stderr, "ERROR cannot open offline files\n");
        return 1;
    }
    static Engine e;
    if (engine_init(&e, low_latency, f0_init, timbre_init) != 0) return 1;
    fprintf(stderr, "READY latency_ms=%.1f latency_samples=%u mode=%s\n", 1000.0 * e.latency / SAMPLE_RATE,
            e.latency, low_latency ? "short" : "standard");
    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    size_t n;
    long blocks = 0;
    while ((n = fread(in, sizeof(float), BLOCK_SIZE, fi)) > 0) {
        for (size_t i = n; i < BLOCK_SIZE; i++) in[i] = 0.0f;
        engine_process(&e, in, out);
        fwrite(out, sizeof(float), BLOCK_SIZE, fo);
        if (++blocks % 47 == 0) engine_meter(&e, stdout);
    }
    fprintf(stderr,
            "DONE underflows_a=%u underflows_b=%u underflows_dry=%u f0_est=%.1f shift_st=%.2f timbre=%.0f "
            "formant=%.3f noise=%.1f gthr=%.1f lvl=%.1f\n",
            e.fa.underflows, e.fb.underflows, e.dry.underflows, e.pt.ready ? pow(2.0, e.pt.est_log2) : 0.0,
            e.cur_st, e.tt.ready ? pow(2.0, e.tt.est_log2) : 0.0, e.formant_cur, e.noise_db, e.gate_thr_db,
            e.lvl_gain_db);
    fclose(fi);
    fclose(fo);
    engine_free(&e);
    return 0;
}

/* ------------------------------------------------------------------ */
/* Live mode                                                           */
/* ------------------------------------------------------------------ */
int main(int argc, char **argv) {
    const char *in_dev = NULL, *out_dev = NULL, *mon_dev = NULL, *off_in = NULL, *off_out = NULL;
    int low_latency = 0;
    double f0_init = 0.0, timbre_init = 0.0;

    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--in") && i + 1 < argc) in_dev = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out_dev = argv[++i];
        else if (!strcmp(argv[i], "--mon") && i + 1 < argc) mon_dev = argv[++i];
        else if (!strcmp(argv[i], "--low-latency") && i + 1 < argc) low_latency = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--f0-init") && i + 1 < argc) f0_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--timbre-init") && i + 1 < argc) timbre_init = atof(argv[++i]);
        else if (!strcmp(argv[i], "--set") && i + 1 < argc) {
            if (apply_kv(argv[++i]) != 0) fprintf(stderr, "WARN bad --set '%s'\n", argv[i]);
        } else if (!strcmp(argv[i], "--offline") && i + 2 < argc) {
            off_in = argv[++i];
            off_out = argv[++i];
        }
    }
    if (off_in) return run_offline(off_in, off_out, low_latency, f0_init, timbre_init);
    if (!in_dev || !out_dev) {
        fprintf(stderr, "Usage: %s --in <source> --out <sink> [--mon <sink>] [--low-latency 0|1] "
                        "[--f0-init Hz] [--timbre-init Hz] [--set key=value ...]\n",
                argv[0]);
        return 1;
    }
    if (mon_dev) snprintf(g_mon.dev, sizeof(g_mon.dev), "%s", mon_dev);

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
}
