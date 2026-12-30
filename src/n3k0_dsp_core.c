/* ------------------------------------------------------------------ */
/* N3K0 Core DSP Engine Translation Unit                              */
/* 100% reentrant, zero-global per-instance DSP pipeline:             */
/*   - Wait-free seqlock parameter sync + X-macro parameter table     */
/*   - 2-tier pre-denoiser (Bark MMSE-LSA + optional Neural GTCRN)    */
/*   - HNM-PSOLA v2 (speech) & True-Envelope MinPhase Cepstral (sing) */
/*   - Source-Filter non-uniform Fant warp + adaptive H1 + breath/fric*/
/*   - TPT-SVF EQ, split-band de-esser, sidechain-HPF comp, K-LUFS    */
/*   - Optional FlashSR HF Polish & RVC v2 Persona (omitted under     */
/*     -DN3K0_DSP_PURE_ONLY=1 for lean DAW/CLAP builds)               */
/* ------------------------------------------------------------------ */
#ifndef _WIN32
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
#else
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif

#include <math.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "n3k0_params.h"
#include "n3k0_log.h"
#include "n3k0_engine_internal.h"
#include "dsp_math.h"
#ifndef N3K0_DSP_PURE_ONLY
#include "n3k0_neural.h"
#endif

/* ------------------------------------------------------------------ */
/* Structured logging hook                                            */
/* ------------------------------------------------------------------ */
static pthread_mutex_t g_n3k0_log_lock = PTHREAD_MUTEX_INITIALIZER;
static N3k0LogFn g_n3k0_log_fn = NULL;
static void *g_n3k0_log_user = NULL;
static int g_n3k0_log_inflight = 0; /* atomic: callbacks currently executing outside lock */
static _Thread_local int g_n3k0_log_cb_depth = 0;

void n3k0_log_set_cb(N3k0LogFn fn, void *user) {
    pthread_mutex_lock(&g_n3k0_log_lock);
    N3k0LogFn prev_fn = g_n3k0_log_fn;
    void *prev_user = g_n3k0_log_user;
    g_n3k0_log_fn = fn;
    g_n3k0_log_user = user;
    pthread_mutex_unlock(&g_n3k0_log_lock);
    if (prev_fn && (prev_fn != fn || prev_user != user)) {
        int self_depth = g_n3k0_log_cb_depth;
        while (__atomic_load_n(&g_n3k0_log_inflight, __ATOMIC_ACQUIRE) > self_depth) {
#ifdef _WIN32
            Sleep(1);
#else
            usleep(50);
#endif
        }
    }
}

static _Thread_local int g_n3k0_log_suppress = 0;

void n3k0_log_set_thread_suppress(int suppress) {
    g_n3k0_log_suppress = suppress ? 1 : 0;
}

void n3k0_logf(int level, const char *fmt, ...) {
    if (!fmt) return;
    char msg[1024];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(msg, sizeof(msg), fmt, ap);
    va_end(ap);

    if (!g_n3k0_log_suppress && level != N3K0_LOG_INFO) {
        /* Copy callback under lock and track inflight count so fn() runs with ZERO locks held! */
        pthread_mutex_lock(&g_n3k0_log_lock);
        N3k0LogFn fn = g_n3k0_log_fn;
        void *user = g_n3k0_log_user;
        if (fn) __atomic_fetch_add(&g_n3k0_log_inflight, 1, __ATOMIC_SEQ_CST);
        pthread_mutex_unlock(&g_n3k0_log_lock);
        if (fn) {
            g_n3k0_log_cb_depth++;
            fn(level, msg, user);
            g_n3k0_log_cb_depth--;
            __atomic_fetch_sub(&g_n3k0_log_inflight, 1, __ATOMIC_RELEASE);
            return;
        }
    }
    const char *tag = (level == N3K0_LOG_ERROR) ? "ERROR"
                    : (level == N3K0_LOG_WARN)  ? "WARN"
                                                : "INFO";
    fprintf(stderr, "%s %s\n", tag, msg);
    fflush(stderr);
}

/* ------------------------------------------------------------------ */
/* UTF-8 safe fopen                                                   */
/* ------------------------------------------------------------------ */
FILE *n3k0_fopen_utf8(const char *path, const char *mode) {
    if (!path || !mode) return NULL;
#ifdef _WIN32
    wchar_t wpath[4096], wmode[16];
    int wp = MultiByteToWideChar(CP_UTF8, 0, path, -1, wpath, 4096);
    int wm = MultiByteToWideChar(CP_UTF8, 0, mode, -1, wmode, 16);
    if (wp > 0 && wm > 0) return _wfopen(wpath, wmode);
#elif defined(__ANDROID__)
    if (strncmp(path, "fd://", 5) == 0) {
        const char *p = path + 5;
        if (*p < '0' || *p > '9') return NULL;
        char *end = NULL;
        long fd = strtol(p, &end, 10);
        if (!end || *end != '\0' || fd < 3 || fd > 65535) return NULL;
        struct stat st;
        if (fstat((int)fd, &st) != 0 || !S_ISREG(st.st_mode)) return NULL;
        int dup_fd = fcntl((int)fd, F_DUPFD_CLOEXEC, 3);
        if (dup_fd < 3) {
            if (dup_fd >= 0) close(dup_fd);
            return NULL;
        }
        if (mode[0] == 'w') {
            (void)ftruncate(dup_fd, 0);
        }
        FILE *fp = fdopen(dup_fd, mode);
        if (!fp) {
            close(dup_fd);
            return NULL;
        }
        (void)fseeko(fp, 0, SEEK_SET);
        return fp;
    }
#endif
    return fopen(path, mode);
}

/* ------------------------------------------------------------------ */
/* Canonical Parameter Table Operations (generated from X-macro)      */
/* ------------------------------------------------------------------ */
int n3k0_param_id_from_key(const char *key) {
    if (!key) return -1;
#define N3K0_X_KEYMATCH(id, k, field, kind, def, lo, hi) \
    if (!strcmp(key, k)) return (int)(id);
    N3K0_PARAM_LIST(N3K0_X_KEYMATCH)
#undef N3K0_X_KEYMATCH
    if (!strcmp(key, "relearn")) return (int)N3K0_PARAM_RELEARN;
    return -1;
}

int n3k0_apply_param_id(Params *p, int *relearn_flag, int id, double v) {
    if (!p || !isfinite(v)) return 0;
    switch (id) {
#define N3K0_X_APPLY(pid, k, field, kind, def, lo, hi)                                 \
    case pid:                                                                          \
        if ((kind) == 0) p->field = clampd(v, (lo), (hi));                             \
        else if ((kind) == 1) p->field = (int)clampd(floor(v + 0.5), (lo), (hi));      \
        else if ((kind) == 2) p->field = (v >= 0.5) ? 1 : 0;                           \
        else p->field = n3k0_quantize_rvc_chunk_ms((int)clampd(floor(v + 0.5), (lo), (hi))); \
        return 1;
        N3K0_PARAM_LIST(N3K0_X_APPLY)
#undef N3K0_X_APPLY
    case N3K0_PARAM_RELEARN:
        if (v >= 0.5 && relearn_flag) *relearn_flag = 1;
        return 1;
    default:
        return 0;
    }
}

int n3k0_apply_param_key(Params *p, int *relearn_flag, const char *key, double v) {
    int id = n3k0_param_id_from_key(key);
    if (id < 0) return 0;
    return n3k0_apply_param_id(p, relearn_flag, id, v);
}

/* ------------------------------------------------------------------ */
/* FIFOs (Biquad & TPT-SVF live in self-contained src/dsp_math.h)     */
/* ------------------------------------------------------------------ */
typedef struct {
    float d[FIFO_CAP];
    unsigned head, count;
    unsigned owed;
    unsigned underflows;
} Fifo;

static void fifo_push(Fifo *f, float v) {
    if (f->owed > 0) {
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

#include "denoise.h"
#include "trackers.h"
#include "source_filter.h"
#include "cepstral.h"
#include "psola.h"

/* ------------------------------------------------------------------ */
/* Per-instance Engine struct (ZERO static globals!)                  */
/* ------------------------------------------------------------------ */
enum { BK_CEP = 0, BK_PSOLA = 1 };

struct N3k0Engine {
    Fifo dry;
    FlagFifo flags;
    unsigned latency;

    SvfFilter hpf1, hpf2;
    SvfFilter contour, body, pres, air;
    SvfFilter comp_sc_hpf;
    DeEsser deess;
    KWeight kw;
    PeakLimiter lim;
    N3k0Spec spec;
    float spec_pre_hist[SF_WIN];
    float spec_post_hist[SF_WIN];
    int spec_tick;
    int spec_was_on;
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
    double io_lat_samples;
    uint32_t io_xruns;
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

    /* input-side gate detector & output-side look-ahead expander */
    double det_env;
    int det_open;
    int win_sum, hold;
    double gate_gain;

    double comp_env;
    double sm_in, sm_makeup, sm_wet, byp, lo_blend;
    double cur_st, applied_st, applied_formant;
    int was_ready, fast_slew, last_voice_mode;
    double contour_st;

    SFStage sf;
    CepStage cep;
    double dl_dry[CEP_MAX_LAT], dl_gate[CEP_MAX_LAT];
    int dl_pos, dl_len;
    /* Exact 2-block SFStage window-center alignment FIFO for Psola metadata */
    float sf_f0_q[4], sf_vp_q[4], sf_ph_q[4];
    int sf_q_pos;
    /* Delay-aligned TimbreTracker formant ring (eliminates 35-57 ms future-phoneme skew!) */
    struct {
        int64_t pos;
        double f1, b1, f2, b2;
    } tt_ring[16];
    int tt_ring_w, tt_ring_n;

    double m_in_sq, m_in_peak, m_out_sq, m_peak;
    int m_blocks;

    /* speech backend (PSOLA) + denoiser + backend switching */
    Denoiser dn;
    unsigned last_dn_delay;
    double last_bark_strength;
    float dn_dry_ring[4096];
    uint64_t dn_dry_pos;
    Psola ps;
    int mode_slew;
    int low_latency;
    int is_offline;
    int backend;
    int cep_auto_active;
    int cep_auto_cnt;
    unsigned lat_active;
    int sw_phase, sw_hold;
    double sw_gain, sm_mute, sm_comp;
    float dry_aligned[BLOCK_SIZE];
    float gate_aligned[BLOCK_SIZE];

#ifndef N3K0_DSP_PURE_ONLY
    N3k0NeuralCtx *neural;
    int gtcrn_tried; /* atomic 0/1 */
    double last_gtcrn_strength;
    unsigned rvc_dry_pos;
    int rvc_active_last;
    int rvc_dsp_skipped;
    int rvc_dsp_preroll;
    int mvc_active_last;
    int mvc_dsp_skipped;
    int pcnsf_active_last;
    int pcnsf_dsp_skipped;
    int svc_active_last;
    int svc_dsp_skipped;
    int np_dry_pos;
    float np_gate_delay[N3K0_NP_LAT_PIPE];
    float w_rvcout[BLOCK_SIZE];
    float w_rvcmix[BLOCK_SIZE];
    float w_yrvc[BLOCK_SIZE];
    float w_rvc_dry[BLOCK_SIZE];
    float w_mvcout[BLOCK_SIZE];
    float w_mvcmix[BLOCK_SIZE];
    float w_ymvc[BLOCK_SIZE];
    float w_mvc_dry[BLOCK_SIZE];
    float w_pcout[BLOCK_SIZE];
    float w_pcmix[BLOCK_SIZE];
    float w_ypc[BLOCK_SIZE];
    float w_pc_dry[BLOCK_SIZE];
    float w_svcout[BLOCK_SIZE];
    float w_svcmix[BLOCK_SIZE];
    float w_ysvc[BLOCK_SIZE];
    float w_svc_dry[BLOCK_SIZE];
#endif

    /* Reentrant per-instance work buffers */
    float w_mono[BLOCK_SIZE];
    float w_raw[BLOCK_SIZE];
    float w_psout[BLOCK_SIZE];
    float w_ydsp[BLOCK_SIZE];
    float w_dsp_dry[BLOCK_SIZE];
    float w_dsp_gate[BLOCK_SIZE];
    float w_sorted[750];
    double w_vbs[BLOCK_SIZE];
    double w_vsf[BLOCK_SIZE];
    double w_dryb[BLOCK_SIZE];
    double w_gateb[BLOCK_SIZE];
    double w_vbuf[BLOCK_SIZE];

    /* Per-instance wait-free seqlock parameter channel */
    pthread_mutex_t param_lock;
    Params ctrl_p;
    uint32_t pub_words[(sizeof(Params) + 3u) / 4u];
    int pub_relearn;    /* atomic epoch */
    uint32_t pub_seq;   /* atomic seqlock counter */

    /* Wait-free atomic RT mirrors (zero lock / zero pow() in live I/O & telemetry) */
    int rt_mon_enable;
    uint32_t rt_mon_gain_bits;
    int rt_np_en;
    uint32_t rt_dn_bits;
    int rt_dn_mode;
    int rt_spec_en;
    int rt_rvc_en;
    int rt_mvc_en;
    int rt_svc_en;
    int rt_pcnsf_en;

    /* Audio-thread-owned working state */
    Params audio_p;
    uint32_t audio_seq;
    int audio_relearn;
    int audio_dirty;
    int audio_relearn_pending;
};

static void engine_sync_rt_mirrors(N3k0Engine *e, const Params *p) {
    __atomic_store_n(&e->rt_mon_enable, p->mon_enable ? 1 : 0, __ATOMIC_RELEASE);
    n3k0_store_f32_bits(&e->rt_mon_gain_bits, (float)pow(10.0, p->mon_gain_db / 20.0));
    __atomic_store_n(&e->rt_np_en, p->neural_polish ? 1 : 0, __ATOMIC_RELEASE);
    n3k0_store_f32_bits(&e->rt_dn_bits, (float)p->denoise);
    __atomic_store_n(&e->rt_dn_mode, p->denoise_mode, __ATOMIC_RELEASE);
    __atomic_store_n(&e->rt_spec_en, p->spec_enable ? 1 : 0, __ATOMIC_RELEASE);
    __atomic_store_n(&e->rt_rvc_en, p->rvc_enable ? 1 : 0, __ATOMIC_RELEASE);
    __atomic_store_n(&e->rt_mvc_en, p->meanvc_enable ? 1 : 0, __ATOMIC_RELEASE);
    __atomic_store_n(&e->rt_svc_en, p->seedvc_enable ? 1 : 0, __ATOMIC_RELEASE);
    __atomic_store_n(&e->rt_pcnsf_en, p->pcnsf_enable ? 1 : 0, __ATOMIC_RELEASE);
}

static void engine_publish_params_locked(N3k0Engine *e, int bump_relearn) {
    engine_sync_rt_mirrors(e, &e->ctrl_p);
    uint32_t seq = __atomic_load_n(&e->pub_seq, __ATOMIC_RELAXED);
    __atomic_store_n(&e->pub_seq, seq + 1u, __ATOMIC_RELEASE);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    if (bump_relearn) {
        __atomic_add_fetch(&e->pub_relearn, 1, __ATOMIC_RELAXED);
    }
    n3k0_seqlock_write_words(e->pub_words, &e->ctrl_p, sizeof(Params));
    __atomic_store_n(&e->pub_seq, seq + 2u, __ATOMIC_RELEASE);
}

/* Off-RT non-blocking trigger for live GTCRN & FlashSR async ONNX loader threads
 * (zero pthread_create / blocking load_lock calls on the real-time audio thread!). */
static void engine_maybe_trigger_neural_loads(N3k0Engine *e, const Params *p) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !p || !e->neural) return;
    if (p->denoise > 0.001 && p->denoise_mode == 1) {
        if (__atomic_exchange_n(&e->gtcrn_tried, 1, __ATOMIC_ACQ_REL) == 0) {
            if (e->is_offline) {
                n3k0_neural_gtcrn_init_sync(e->neural, 0);
            } else {
                n3k0_neural_gtcrn_start_load_async(e->neural);
            }
        }
    }
    int svc_w = p->seedvc_enable;
    int mvc_w = p->meanvc_enable && !svc_w;
    int rvc_w = p->rvc_enable && !svc_w && !mvc_w;
    int pc_w = p->pcnsf_enable && !svc_w && !mvc_w && !rvc_w;
    if (p->neural_polish && !rvc_w && !pc_w) {
        if (!n3k0_neural_np_init_tried(e->neural)) {
            if (e->is_offline) {
                (void)n3k0_neural_np_load_sync(e->neural);
            } else {
                n3k0_neural_np_start_load_async(e->neural);
            }
        }
    }
#else
    (void)e; (void)p;
#endif
}

static double target_shift_st(const N3k0Engine *e, const Params *p) {
    switch (p->pitch_mode) {
    case PITCH_FIXED:
        return p->pitch_st;
    case PITCH_AUTO:
        if (!e->pt.ready) {
            return (p->voice_mode == MODE_MASC)
                       ? clampd(e->cur_st, -p->max_st, 0.0)
                       : clampd(e->cur_st, 0.0, p->max_st);
        }
        if (p->voice_mode == MODE_MASC)
            return clampd(12.0 * (log2(p->target_hz) - e->pt.est_log2), -p->max_st, 0.0);
        return clampd(12.0 * (log2(p->target_hz) - e->pt.est_log2), 0.0, p->max_st);
    default:
        return 0.0;
    }
}

static double formant_target(const N3k0Engine *e, const Params *p) {
    if (!p->auto_formant || !e->tt.ready) return p->formant;
    double w = e->tt.conf;
    double est_gm = pow(2.0, e->tt.est_log2);
    if (p->voice_mode == MODE_MASC) {
        double mult = pow(2.0, w * (log2(REF_FEMALE_GM) - e->tt.est_log2));
        double max_mult = 1.25;
        if (e->pt.ready) {
            double f0_e = pow(2.0, e->pt.est_log2);
            double fem_p = clampd((f0_e - 155.0) / 45.0, 0.0, 1.0);
            max_mult = 1.25 - 0.17 * fem_p;
        }
        mult = clampd(mult, 0.85, max_mult);
        double f = p->formant * mult;
        /* VTL-targeted floor allows soprano-VTL females (est_gm > 1450) full adult male depth */
        double vtl_floor = clampd(1155.0 / fmax(est_gm, 900.0), 0.76, 0.79);
        if (p->formant <= 1.0) f = clampd(f, fmin(vtl_floor, p->formant), 1.0);
        return clampd(f, 0.7, 1.5);
    }
    double mult = pow(2.0, w * (log2(REF_MALE_GM) - e->tt.est_log2));
    double min_mult = 0.80;
    if (e->pt.ready) {
        double f0_e = pow(2.0, e->pt.est_log2);
        double male_p = clampd((182.0 - f0_e) / 32.0, 0.0, 1.0);
        min_mult = 0.80 + 0.16 * male_p;
    }
    mult = clampd(mult, min_mult, 1.17);
    double f = p->formant * mult;
    /* VTL-targeted ceiling (output GM <= 1515 Hz): gives deep bass voices full feminine resonance
     * (up to ~1.29x) while preventing chipmunk/childlike over-shifting on tenors! */
    double vtl_ceil = clampd(1515.0 / fmax(est_gm, 900.0), 1.25, 1.29);
    if (p->formant >= 1.0) f = clampd(f, 1.0, fmax(vtl_ceil, p->formant));
    return clampd(f, 0.7, 1.5);
}

static void engine_update_filters(N3k0Engine *e, const Params *p) {
    if (e->hpf_mode != p->voice_mode) {
        double hpf_fc = (p->voice_mode == MODE_MASC) ? 60.0 : 80.0;
        svf_set_highpass(&e->hpf1, hpf_fc, 0.5412, SAMPLE_RATE);
        svf_set_highpass(&e->hpf2, hpf_fc, 1.3066, SAMPLE_RATE);
        e->hpf_mode = p->voice_mode;
    }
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

N3k0Engine *n3k0_engine_create(const N3k0EngineInitOpts *opts) {
    N3k0Engine *e = (N3k0Engine *)calloc(1, sizeof(N3k0Engine));
    if (!e) return NULL;

    Params p = opts ? opts->initial_params : n3k0_params_default();
    int low_latency = (opts && opts->low_latency) ? 1 : 0;
    int is_offline = (opts && opts->is_offline) ? 1 : 0;
    double f0_init = opts ? opts->f0_init : 0.0;
    double timbre_init = opts ? opts->timbre_init : 0.0;
    double h12_init = opts ? opts->h12_init : NAN;
    double conf_init = opts ? opts->conf_init : NAN;

    pthread_mutex_init(&e->param_lock, NULL);
    e->ctrl_p = p;
    e->audio_p = p;
    e->audio_dirty = 1;
    e->low_latency = low_latency;
    e->is_offline = is_offline;
    engine_publish_params_locked(e, 0);
    e->audio_seq = __atomic_load_n(&e->pub_seq, __ATOMIC_ACQUIRE);
    e->audio_relearn = __atomic_load_n(&e->pub_relearn, __ATOMIC_ACQUIRE);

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
    memset(e->spec_pre_hist, 0, sizeof(e->spec_pre_hist));
    memset(e->spec_post_hist, 0, sizeof(e->spec_post_hist));
    e->spec_tick = 0;
    e->spec_was_on = 0;
    svf_set_highpass(&e->comp_sc_hpf, 120.0, 0.7071, SAMPLE_RATE);
    e->hpf_mode = -1;

#ifndef N3K0_DSP_PURE_ONLY
    e->neural = n3k0_neural_create(!is_offline, opts ? opts->force_np_pipe : 0);
    if (e->neural && p.denoise > 0.001 && p.denoise_mode == 1) {
        __atomic_store_n(&e->gtcrn_tried, 1, __ATOMIC_RELEASE);
        n3k0_neural_gtcrn_init_sync(e->neural, !is_offline);
    }
#endif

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
    e->sm_mute = p.mute ? 0.0 : 1.0;
    e->sm_comp = p.comp;

    /* Initialize denoiser delay & active state identically to n3k0_engine_reset_dsp so block-0 latency is exact */
#ifndef N3K0_DSP_PURE_ONLY
    int gtcrn_init_ok = (e->neural && n3k0_neural_gtcrn_is_available(e->neural)) ? 1 : 0;
    e->dn.active = (p.denoise > 0.001 && !(p.denoise_mode == 1 && gtcrn_init_ok)) ? 1 : 0;
    e->last_bark_strength = e->dn.active ? p.denoise : 0.0;
    e->last_gtcrn_strength = (p.denoise > 0.001 && p.denoise_mode == 1 && gtcrn_init_ok) ? p.denoise : 0.0;
    e->last_dn_delay = (p.denoise > 0.001)
                           ? ((p.denoise_mode == 1 && gtcrn_init_ok)
                                  ? n3k0_neural_gtcrn_latency(e->neural)
                                  : (unsigned)DN_HOP)
                           : 0u;
#else
    e->dn.active = (p.denoise > 0.001) ? 1 : 0;
    e->last_bark_strength = e->dn.active ? p.denoise : 0.0;
    e->last_dn_delay = (p.denoise > 0.001) ? (unsigned)DN_HOP : 0u;
#endif

    engine_update_filters(e, &p);
    e->gate_gain = 0.0;
    e->sm_in = pow(10.0, p.input_gain_db / 20.0);
    e->sm_makeup = pow(10.0, p.makeup_db / 20.0);
    e->sm_wet = p.wet;
    e->byp = p.bypass ? 1.0 : 0.0;
    e->lo_blend = (fabs(e->cur_st) < 0.01 && fabs(e->formant_cur - 1.0) < 0.003) ? 0.0 : 1.0;
    e->applied_st = e->cur_st;
    e->applied_formant = e->formant_cur;

#ifndef N3K0_DSP_PURE_ONLY
    int offline_rvc_active = 0;
    int offline_pcnsf_active = 0;
    int offline_mvc_active = 0;
    int offline_svc_active = 0;
    if (e->neural && opts && opts->rvc_voice && opts->rvc_voice[0]) {
        if (!opts->rvc_vec || !opts->rvc_vec[0]) {
            n3k0_logf(N3K0_LOG_WARN, "--rvc-voice requires --rvc-vec (skipping RVC Persona load)");
        } else if (is_offline) {
            if (n3k0_neural_rvc_load_sync(e->neural, opts->rvc_voice, opts->rvc_vec,
                                          opts->rvc_fcpe ? opts->rvc_fcpe : "",
                                          opts->rvc_index ? opts->rvc_index : "",
                                          opts->rvc_voice2 ? opts->rvc_voice2 : "",
                                          p.rvc_ep, p.rvc_chunk_ms, p.rvc_enable)) {
                if (p.rvc_enable) offline_rvc_active = 1;
            }
        } else {
            n3k0_neural_rvc_request_load_async(e->neural, opts->rvc_voice, opts->rvc_vec,
                                               opts->rvc_fcpe ? opts->rvc_fcpe : "",
                                               opts->rvc_index ? opts->rvc_index : "",
                                               opts->rvc_voice2 ? opts->rvc_voice2 : "",
                                               p.rvc_ep);
        }
    }
    if (e->neural && opts && opts->meanvc_dir && opts->meanvc_dir[0] &&
        opts->meanvc_ref && opts->meanvc_ref[0]) {
        if (is_offline) {
            if (n3k0_neural_mvc_load_sync(e->neural, opts->meanvc_dir, opts->meanvc_ref,
                                          opts->meanvc_ref2 ? opts->meanvc_ref2 : "",
                                          p.meanvc_preset, p.rvc_ep, p.meanvc_enable)) {
                if (p.meanvc_enable) offline_mvc_active = 1;
            }
        } else {
            n3k0_neural_mvc_request_load_async(e->neural, opts->meanvc_dir, opts->meanvc_ref,
                                               opts->meanvc_ref2 ? opts->meanvc_ref2 : "",
                                               p.meanvc_preset, p.rvc_ep);
        }
    }
    if (e->neural && opts &&
        ((opts->pcnsf_model && opts->pcnsf_model[0]) || opts->load_pcnsf || (is_offline && p.pcnsf_enable))) {
        const char *pm = (opts->pcnsf_model && opts->pcnsf_model[0]) ? opts->pcnsf_model : "";
        if (is_offline) {
            if (n3k0_neural_pcnsf_load_sync(e->neural, pm, p.rvc_ep, low_latency, p.pcnsf_enable)) {
                if (p.pcnsf_enable) offline_pcnsf_active = 1;
            }
        } else {
            n3k0_neural_pcnsf_request_load_async(e->neural, pm, p.rvc_ep, low_latency);
        }
    }
    if (e->neural && opts && opts->seedvc_dir && opts->seedvc_dir[0] &&
        opts->seedvc_ref && opts->seedvc_ref[0]) {
        if (is_offline) {
            if (n3k0_neural_svc_load_sync(e->neural, opts->seedvc_dir, opts->seedvc_ref,
                                          p.rvc_ep, p.seedvc_chunk_ms, p.seedvc_enable)) {
                if (p.seedvc_enable) offline_svc_active = 1;
            }
        } else {
            n3k0_neural_svc_request_load_async(e->neural, opts->seedvc_dir, opts->seedvc_ref,
                                               p.rvc_ep, p.seedvc_chunk_ms);
        }
    }
    int np_blocked_offline = !offline_svc_active && !offline_mvc_active && (offline_rvc_active || offline_pcnsf_active);
    if (e->neural && p.neural_polish && !np_blocked_offline &&
        n3k0_neural_np_load_sync(e->neural)) {
        n3k0_neural_np_set_initial_active(e->neural);
    }
#endif
    return e;
}

void n3k0_engine_destroy(N3k0Engine *e) {
    if (!e) return;
#ifndef N3K0_DSP_PURE_ONLY
    n3k0_neural_destroy(e->neural);
    e->neural = NULL;
#endif
    pthread_mutex_destroy(&e->param_lock);
    free(e);
}

/* Allocation-free, lock-free RT-safe in-place DSP reset (CLAP plug_reset / libn3k0dsp) */
void n3k0_engine_reset_dsp(N3k0Engine *e) {
    if (!e) return;
    uint32_t s1 = __atomic_load_n(&e->pub_seq, __ATOMIC_ACQUIRE);
    if (s1 != e->audio_seq && (s1 & 1u) == 0u) {
        Params tmp_p;
        n3k0_seqlock_read_words(&tmp_p, e->pub_words, sizeof(Params));
        int tmp_rl = __atomic_load_n(&e->pub_relearn, __ATOMIC_RELAXED);
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        uint32_t s2 = __atomic_load_n(&e->pub_seq, __ATOMIC_RELAXED);
        if (s1 == s2) {
            e->audio_p = tmp_p;
            e->audio_relearn = tmp_rl;
            e->audio_seq = s1;
        }
    }
    e->audio_dirty = 0;
    e->audio_relearn_pending = 0;
    const Params *p = &e->audio_p;
    FILE *saved_f0dump = e->ps.f0dump;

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
    int gtcrn_ok = 0;
#ifndef N3K0_DSP_PURE_ONLY
    if (e->neural) {
        gtcrn_ok = n3k0_neural_gtcrn_is_available(e->neural);
        if (gtcrn_ok) n3k0_neural_gtcrn_reset(e->neural);
        n3k0_neural_rvc_reset_stream(e->neural);
        float *rvc_dry = n3k0_neural_rvc_dry_ring_buf(e->neural);
        if (rvc_dry) memset(rvc_dry, 0, sizeof(float) * N3K0_NEURAL_DRY_CAP);
        e->rvc_dry_pos = 0;
        e->rvc_active_last = 0;
        e->rvc_dsp_skipped = 0;
        e->rvc_dsp_preroll = 0;
        n3k0_neural_mvc_reset_stream(e->neural);
        e->mvc_active_last = 0;
        e->mvc_dsp_skipped = 0;
        n3k0_neural_pcnsf_reset_stream(e->neural);
        e->pcnsf_active_last = 0;
        e->pcnsf_dsp_skipped = 0;
        n3k0_neural_svc_reset_stream(e->neural);
        e->svc_active_last = 0;
        e->svc_dsp_skipped = 0;
        n3k0_neural_np_reset_state(e->neural);
        float *np_del = n3k0_neural_np_dry_delay_buf(e->neural);
        if (np_del) memset(np_del, 0, sizeof(float) * N3K0_NP_LAT_PIPE);
        memset(e->np_gate_delay, 0, sizeof(e->np_gate_delay));
        e->np_dry_pos = 0;
        e->last_gtcrn_strength = (p->denoise > 0.001 && p->denoise_mode == 1) ? p->denoise : 0.0;
    }
#endif
    e->dn.active = (p->denoise > 0.001 && !(p->denoise_mode == 1 && gtcrn_ok)) ? 1 : 0;
    e->last_bark_strength = e->dn.active ? p->denoise : 0.0;
    e->mode_slew = 0;
    sf_init(&e->sf);
    cep_init(&e->cep, e->low_latency);
    deesser_init(&e->deess, SAMPLE_RATE);
    kw_init(&e->kw, SAMPLE_RATE);
    lim_init(&e->lim);
    n3k0_spec_init(&e->spec);
    memset(e->spec_pre_hist, 0, sizeof(e->spec_pre_hist));
    memset(e->spec_post_hist, 0, sizeof(e->spec_post_hist));
    e->spec_tick = 0;
    e->spec_was_on = 0;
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
    e->ps.f0dump = saved_f0dump;
    e->backend = (p->pitch_mode == PITCH_OFF) ? BK_CEP : BK_PSOLA;
    e->cep_auto_active = 0;
    e->cep_auto_cnt = 0;
    e->lat_active = (e->backend == BK_CEP) ? 0 : (unsigned)e->ps.lat;
    e->dl_len = (e->backend == BK_CEP) ? e->cep.lat : SF_LAT;
    e->dl_pos = 0;
    memset(e->dl_dry, 0, sizeof(e->dl_dry));
    memset(e->dl_gate, 0, sizeof(e->dl_gate));
    memset(e->sf_f0_q, 0, sizeof(e->sf_f0_q));
    memset(e->sf_vp_q, 0, sizeof(e->sf_vp_q));
    memset(e->sf_ph_q, 0, sizeof(e->sf_ph_q));
    e->sf_q_pos = 0;
    memset(e->tt_ring, 0, sizeof(e->tt_ring));
    e->tt_ring_w = 0;
    e->tt_ring_n = 0;
    memset(e->dn_dry_ring, 0, sizeof(e->dn_dry_ring));
    e->dn_dry_pos = 0;
#ifndef N3K0_DSP_PURE_ONLY
    e->last_dn_delay = (p->denoise > 0.001)
                           ? ((p->denoise_mode == 1 && gtcrn_ok)
                                  ? n3k0_neural_gtcrn_latency(e->neural)
                                  : (unsigned)DN_HOP)
                           : 0u;
#else
    e->last_dn_delay = (p->denoise > 0.001) ? (unsigned)DN_HOP : 0u;
#endif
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
    e->sm_comp = p->comp;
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

/* ------------------------------------------------------------------ */
/* Parameter Setters (non-RT seqlock & wait-free RT)                  */
/* ------------------------------------------------------------------ */
int n3k0_engine_set_param_id(N3k0Engine *e, int param_id, double value) {
    if (!e) return 0;
    pthread_mutex_lock(&e->param_lock);
    int rl = 0;
    int ok = n3k0_apply_param_id(&e->ctrl_p, &rl, param_id, value);
    Params snap = e->ctrl_p;
    if (ok) engine_publish_params_locked(e, rl);
    pthread_mutex_unlock(&e->param_lock);
    if (ok) engine_maybe_trigger_neural_loads(e, &snap);
    return ok;
}

int n3k0_engine_set_param_key(N3k0Engine *e, const char *key, double value) {
    int id = n3k0_param_id_from_key(key);
    if (id < 0) return 0;
    return n3k0_engine_set_param_id(e, id, value);
}

int n3k0_engine_set_params_id_batch(N3k0Engine *e, const N3k0ParamKv *items, int count) {
    if (!e || !items || count <= 0) return 0;
    int applied = 0;
    int rl = 0;
    pthread_mutex_lock(&e->param_lock);
    for (int i = 0; i < count; i++) {
        if (n3k0_apply_param_id(&e->ctrl_p, &rl, items[i].id, items[i].val)) applied++;
    }
    Params snap = e->ctrl_p;
    if (applied > 0) engine_publish_params_locked(e, rl);
    pthread_mutex_unlock(&e->param_lock);
    if (applied > 0) engine_maybe_trigger_neural_loads(e, &snap);
    return applied;
}

void n3k0_engine_relearn(N3k0Engine *e) {
    if (!e) return;
    pthread_mutex_lock(&e->param_lock);
    engine_publish_params_locked(e, 1);
    pthread_mutex_unlock(&e->param_lock);
}

int n3k0_engine_set_param_id_rt(N3k0Engine *e, int param_id, double value) {
    if (!e) return 0;
    int rl = 0;
    int ok = n3k0_apply_param_id(&e->audio_p, &rl, param_id, value);
    if (ok) {
        e->audio_dirty = 1;
        if (rl) e->audio_relearn_pending = 1;
        engine_sync_rt_mirrors(e, &e->audio_p);
    }
    return ok;
}

int n3k0_engine_set_param_key_rt(N3k0Engine *e, const char *key, double value) {
    int id = n3k0_param_id_from_key(key);
    if (id < 0) return 0;
    return n3k0_engine_set_param_id_rt(e, id, value);
}

int n3k0_engine_rt_mon_enable(const N3k0Engine *e) {
    return e ? __atomic_load_n(&e->rt_mon_enable, __ATOMIC_ACQUIRE) : 0;
}

float n3k0_engine_rt_mon_gain(const N3k0Engine *e) {
    return e ? n3k0_load_f32_bits(&e->rt_mon_gain_bits) : 0.0f;
}

void n3k0_engine_rvc_load_async(N3k0Engine *e, const char *voice, const char *voice2,
                                const char *vec, const char *fcpe, const char *idx_path) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    /* Execute directly on the non-RT control thread — zero calloc/pthread_create/locks on RT audio thread! */
    pthread_mutex_lock(&e->param_lock);
    int ep = e->ctrl_p.rvc_ep;
    pthread_mutex_unlock(&e->param_lock);
    n3k0_neural_rvc_request_load_async(e->neural, voice ? voice : "", vec ? vec : "",
                                       fcpe ? fcpe : "", idx_path ? idx_path : "",
                                       voice2 ? voice2 : "", ep);
#else
    (void)e; (void)voice; (void)voice2; (void)vec; (void)fcpe; (void)idx_path;
#endif
}

void n3k0_engine_rvc_unload_async(N3k0Engine *e) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    n3k0_neural_rvc_unload_async(e->neural);
#else
    (void)e;
#endif
}

void n3k0_engine_mvc_load_async(N3k0Engine *e, const char *dir, const char *ref1,
                                const char *ref2, int preset) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    pthread_mutex_lock(&e->param_lock);
    int ep = e->ctrl_p.rvc_ep;
    pthread_mutex_unlock(&e->param_lock);
    n3k0_neural_mvc_request_load_async(e->neural, dir ? dir : "", ref1 ? ref1 : "",
                                       ref2 ? ref2 : "", preset ? 1 : 0, ep);
#else
    (void)e; (void)dir; (void)ref1; (void)ref2; (void)preset;
#endif
}

void n3k0_engine_mvc_unload_async(N3k0Engine *e) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    n3k0_neural_mvc_unload_async(e->neural);
#else
    (void)e;
#endif
}

void n3k0_engine_pcnsf_load_async(N3k0Engine *e, const char *model_path) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    pthread_mutex_lock(&e->param_lock);
    int ep = e->ctrl_p.rvc_ep;
    pthread_mutex_unlock(&e->param_lock);
    n3k0_neural_pcnsf_request_load_async(e->neural, model_path ? model_path : "", ep, e->low_latency);
#else
    (void)e; (void)model_path;
#endif
}

void n3k0_engine_pcnsf_unload_async(N3k0Engine *e) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    n3k0_neural_pcnsf_unload_async(e->neural);
#else
    (void)e;
#endif
}

void n3k0_engine_svc_load_async(N3k0Engine *e, const char *dir, const char *ref_path) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    pthread_mutex_lock(&e->param_lock);
    int ep = e->ctrl_p.rvc_ep;
    int cms = e->ctrl_p.seedvc_chunk_ms;
    pthread_mutex_unlock(&e->param_lock);
    n3k0_neural_svc_request_load_async(e->neural, dir ? dir : "", ref_path ? ref_path : "", ep, cms);
#else
    (void)e; (void)dir; (void)ref_path;
#endif
}

void n3k0_engine_svc_unload_async(N3k0Engine *e) {
#ifndef N3K0_DSP_PURE_ONLY
    if (!e || !e->neural) return;
    n3k0_neural_svc_unload_async(e->neural);
#else
    (void)e;
#endif
}

/* ------------------------------------------------------------------ */
/* Core Real-Time Block Processing (mono 48 kHz, BLOCK_SIZE = 256)    */
/* ------------------------------------------------------------------ */
void n3k0_engine_process(N3k0Engine *e, const float *in, float *out) {
    if (!e || !in || !out) return;

    /* Wait-free seqlock pull from external writers (zero mutex lock on steady-state RT blocks) */
    uint32_t s1 = __atomic_load_n(&e->pub_seq, __ATOMIC_ACQUIRE);
    if (s1 != e->audio_seq && (s1 & 1u) == 0u) {
        Params tmp_p;
        n3k0_seqlock_read_words(&tmp_p, e->pub_words, sizeof(Params));
        int tmp_rl = __atomic_load_n(&e->pub_relearn, __ATOMIC_RELAXED);
        __atomic_thread_fence(__ATOMIC_ACQUIRE);
        uint32_t s2 = __atomic_load_n(&e->pub_seq, __ATOMIC_RELAXED);
        if (s1 == s2) {
            e->audio_p = tmp_p;
            e->audio_dirty = 1;
            e->audio_seq = s1;
            if (tmp_rl != e->audio_relearn) {
                e->audio_relearn = tmp_rl;
                e->audio_relearn_pending = 1;
            }
        }
    }

    Params p = e->audio_p;
    int dirty = e->audio_dirty;
    e->audio_dirty = 0;
    int relearn = e->audio_relearn_pending;
    e->audio_relearn_pending = 0;

    if (p.voice_mode != e->last_voice_mode) {
        e->last_voice_mode = p.voice_mode;
        e->spk_cusum = 0.0;
        if (e->spk_xfade > 0) {
            e->spk_xfade = 0;
            tt_recompute(&e->tt);
        }
        e->mode_slew = 16;
        e->fast_slew = SAMPLE_RATE / BLOCK_SIZE;
        engine_update_filters(e, &p);
    }
    if (dirty) engine_update_filters(e, &p);
    if (relearn) {
        pt_reset(&e->pt);
        tt_reset(&e->tt);
        e->sf.h12_ema = (p.voice_mode == MODE_MASC) ? 6.0 : 10.0;
        e->cep.h12_ema = e->sf.h12_ema;
        e->spk_cusum = 0.0;
        e->spk_xfade = 0;
        e->relearn_epoch++;
    }

    /* ---- backend: PSOLA for speech, True-Envelope MinPhase Cepstral for singing ---- */
    double tgt_peek = target_shift_st(e, &p);
    int want = BK_PSOLA;
    if (p.pitch_mode == PITCH_OFF) {
        want = BK_CEP;
        e->cep_auto_active = 0;
        e->cep_auto_cnt = 0;
    } else if (p.auto_cep && fabs(e->formant_cur - 1.0) > 0.015) {
        int is_quiet = (!e->det_open || e->gate_gain < 0.15 || e->det_env < 2.5e-5);
        int can_enter = (p.pitch_mode == PITCH_FIXED)
                            ? (fabs(p.pitch_st) < 0.05)
                            : (e->pt.ready && e->pt.n_eff >= 60.0 && fabs(tgt_peek) < 0.30);
        int must_exit = (p.pitch_mode == PITCH_FIXED)
                            ? (fabs(p.pitch_st) >= 0.05)
                            : (!e->pt.ready || fabs(tgt_peek) > 0.55);
        if (e->cep_auto_active) {
            if (must_exit && (is_quiet || p.pitch_mode == PITCH_FIXED || fabs(tgt_peek) > 1.25)) {
                e->cep_auto_active = 0;
                e->cep_auto_cnt = 0;
            }
        } else if (can_enter && is_quiet) {
            if (++e->cep_auto_cnt >= 4 || e->gate_gain < 0.12) {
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
#ifndef N3K0_DSP_PURE_ONLY
        if (e->rvc_dsp_skipped || e->mvc_dsp_skipped || e->svc_dsp_skipped || e->pcnsf_dsp_skipped)
            e->sw_gain = 0.0;
#endif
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
                e->fast_slew = SAMPLE_RATE / BLOCK_SIZE;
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
            e->sw_phase = 3;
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
        const int xf_len = 112;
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
        double fstep = 0.04;
        e->formant_cur += clampd(ftgt - e->formant_cur, -fstep, fstep);
        e->mode_slew--;
    } else if (!p.auto_formant) {
        double fstep = 0.04;
        e->formant_cur += clampd(ftgt - e->formant_cur, -fstep, fstep);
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
    if (e->pt.ready && !e->was_ready) e->fast_slew = SAMPLE_RATE / BLOCK_SIZE;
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

    /* ---- intonation contour ---- */
    double ctgt = 0.0;
    const double iw = clampd(fabs(e->cur_st) / 3.0, 0.0, 1.0);
    if (e->backend == BK_PSOLA) {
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
        e->applied_st = e->cur_st + e->contour_st;
        e->applied_formant = e->formant_cur;
    }

    /* ---- gate threshold ---- */
    if (p.auto_gate && e->nf_n >= 94) e->gate_thr_db = clampd(e->noise_db + 12.0, -72.0, -32.0);
    else e->gate_thr_db = p.gate_db;

    /* ---- input stage ---- */
    float *mono = e->w_mono;
    float *raw_mono = e->w_raw;
    const double tgt_in = pow(10.0, p.input_gain_db / 20.0);
    const double open_thr = pow(10.0, e->gate_thr_db / 20.0);
    const double close_thr = open_thr * 0.63;
    const int gate_on = p.auto_gate || p.gate_db > -89.5;
    const double det_c = exp(-1.0 / (0.010 * SAMPLE_RATE));
    double blk_sq = 0.0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        e->sm_in += 0.002 * (tgt_in - e->sm_in);
        double x = isfinite(in[i]) ? clampd((double)in[i], -1e4, 1e4) : 0.0;
        double m = svf_run(&e->hpf2, svf_run(&e->hpf1, x * e->sm_in));
        mono[i] = (float)m;
        raw_mono[i] = (float)m;
        if (fabs(m) > e->m_in_peak) e->m_in_peak = fabs(m);
    }

    /* ---- 2-tier pre-PSOLA denoiser (Bark Pure-DSP + optional Neural GTCRN) ---- */
    unsigned prev_dn_delay = e->last_dn_delay;
    unsigned dn_delay = 0;
    int was_bark = e->dn.active;
#ifndef N3K0_DSP_PURE_ONLY
    int gtcrn_avail = e->neural ? n3k0_neural_gtcrn_is_available(e->neural) : 0;
    int was_gtcrn = (gtcrn_avail && n3k0_neural_gtcrn_is_active(e->neural));
    int want_gtcrn = 0;
    if (e->neural && p.denoise > 0.001 && p.denoise_mode == 1) {
        /* Deterministic sync load in offline mode only; live async load is triggered off-RT in set_param! */
        if (e->is_offline && __atomic_exchange_n(&e->gtcrn_tried, 1, __ATOMIC_ACQ_REL) == 0) {
            n3k0_neural_gtcrn_init_sync(e->neural, 0);
            gtcrn_avail = n3k0_neural_gtcrn_is_available(e->neural);
        }
        want_gtcrn = gtcrn_avail;
    }

    if (want_gtcrn) {
        int gtcrn_ready_now = was_gtcrn;
        if (!was_gtcrn && e->dn_dry_pos > 0u) {
            if (n3k0_neural_gtcrn_prime_async_poll(e->neural, e->dn_dry_ring, e->dn_dry_pos)) {
                float prev_out[BLOCK_SIZE];
                memcpy(prev_out, mono, sizeof(prev_out));
                if (was_bark) {
                    dn_process(&e->dn, prev_out, BLOCK_SIZE,
                               e->last_bark_strength > 0.001 ? e->last_bark_strength : p.denoise);
                    dn_reset(&e->dn);
                }
                n3k0_neural_gtcrn_process(e->neural, mono, BLOCK_SIZE, p.denoise);
                for (int i = 0; i < BLOCK_SIZE; i++) {
                    float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
                    mono[i] = (1.0f - w) * prev_out[i] + w * mono[i];
                }
                gtcrn_ready_now = 1;
            } else if (was_bark) {
                dn_process(&e->dn, mono, BLOCK_SIZE,
                           e->last_bark_strength > 0.001 ? e->last_bark_strength : p.denoise);
                dn_delay = DN_HOP;
            }
        } else {
            if (was_bark) dn_reset(&e->dn);
            n3k0_neural_gtcrn_process(e->neural, mono, BLOCK_SIZE, p.denoise);
            gtcrn_ready_now = 1;
        }
        if (gtcrn_ready_now) {
            e->last_gtcrn_strength = p.denoise;
            dn_delay = n3k0_neural_gtcrn_latency(e->neural);
        }
    } else if (p.denoise > 0.001) {
        float prev_out[BLOCK_SIZE];
        int xfade = (!was_bark && e->dn_dry_pos > 0u);
        if (xfade) {
            memcpy(prev_out, mono, sizeof(prev_out));
            if (was_gtcrn) {
                n3k0_neural_gtcrn_process(e->neural, prev_out, BLOCK_SIZE,
                                          e->last_gtcrn_strength > 0.001 ? e->last_gtcrn_strength : p.denoise);
            }
            dn_prime(&e->dn, e->dn_dry_ring, e->dn_dry_pos, p.denoise);
        }
        if (gtcrn_avail && (n3k0_neural_gtcrn_is_active(e->neural) || n3k0_neural_gtcrn_is_dirty(e->neural))) {
            n3k0_neural_gtcrn_reset(e->neural);
        }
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
                n3k0_neural_gtcrn_process(e->neural, prev_out, BLOCK_SIZE,
                                          e->last_gtcrn_strength > 0.001 ? e->last_gtcrn_strength : 1.0);
                n3k0_neural_gtcrn_reset(e->neural);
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
            if (gtcrn_avail && (n3k0_neural_gtcrn_is_active(e->neural) || n3k0_neural_gtcrn_is_dirty(e->neural))) {
                n3k0_neural_gtcrn_reset(e->neural);
            }
            if (was_bark) dn_reset(&e->dn);
        }
    }
#else
    if (p.denoise > 0.001) {
        float prev_out[BLOCK_SIZE];
        int xfade = (!was_bark && e->dn_dry_pos > 0u);
        if (xfade) {
            memcpy(prev_out, mono, sizeof(prev_out));
            dn_prime(&e->dn, e->dn_dry_ring, e->dn_dry_pos, p.denoise);
        }
        dn_process(&e->dn, mono, BLOCK_SIZE, p.denoise);
        if (xfade) {
            for (int i = 0; i < BLOCK_SIZE; i++) {
                float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
                mono[i] = (1.0f - w) * prev_out[i] + w * mono[i];
            }
        }
        e->last_bark_strength = p.denoise;
        dn_delay = DN_HOP;
    } else if (was_bark && e->dn_dry_pos > 0u) {
        float prev_out[BLOCK_SIZE];
        memcpy(prev_out, mono, sizeof(prev_out));
        dn_process(&e->dn, prev_out, BLOCK_SIZE,
                   e->last_bark_strength > 0.001 ? e->last_bark_strength : 1.0);
        dn_reset(&e->dn);
        for (int i = 0; i < BLOCK_SIZE; i++) {
            float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
            mono[i] = (1.0f - w) * prev_out[i] + w * mono[i];
        }
    } else if (was_bark) {
        dn_reset(&e->dn);
    }
#endif

    int xfade_dry = (e->dn_dry_pos > 0u && dn_delay != prev_dn_delay);
    e->last_dn_delay = dn_delay;
#ifndef N3K0_DSP_PURE_ONLY
    float *rvc_dry_ring = e->neural ? n3k0_neural_rvc_dry_ring_buf(e->neural) : NULL;
#endif
    for (int i = 0; i < BLOCK_SIZE; i++) {
        e->dn_dry_ring[e->dn_dry_pos & 4095u] = raw_mono[i];
        float raw_al = e->dn_dry_ring[(e->dn_dry_pos - dn_delay) & 4095u];
        if (xfade_dry) {
            float old_al = e->dn_dry_ring[(e->dn_dry_pos - prev_dn_delay) & 4095u];
            float w = 0.5f - 0.5f * cosf(3.14159265f * ((float)i + 0.5f) / (float)BLOCK_SIZE);
            raw_al = (1.0f - w) * old_al + w * raw_al;
        }
        e->dn_dry_pos++;

        if (!isfinite(mono[i])) mono[i] = 0.0f;
        double m = (double)mono[i];
        e->m_in_sq += (double)raw_mono[i] * (double)raw_mono[i];
        blk_sq += m * m;
        tt_feed(&e->tt, m);

        if (!isfinite(e->det_env)) e->det_env = 0.0;
        e->det_env = det_c * e->det_env + (1.0 - det_c) * m * m;
        double r = sqrt(e->det_env);
        if (!gate_on) e->det_open = 1;
        else if (e->det_open && r < close_thr) e->det_open = 0;
        else if (!e->det_open && r > open_thr) e->det_open = 1;

        fifo_push(&e->dry, raw_al);
#ifndef N3K0_DSP_PURE_ONLY
        if (rvc_dry_ring) {
            rvc_dry_ring[e->rvc_dry_pos & N3K0_NEURAL_DRY_MASK] = raw_al;
            e->rvc_dry_pos++;
        }
#endif
        FlagFifo *f = &e->flags;
        if (f->count < FIFO_CAP) {
            f->d[(f->head + f->count) & FIFO_MASK] = (uint8_t)e->det_open;
            f->count++;
        }
    }

    /* ---- noise floor tracker (O(N) iterative quickselect) ---- */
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

    /* ---- speech path (HNM-PSOLA v2) ---- */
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
#ifndef N3K0_DSP_PURE_ONLY
    int svc_want = p.seedvc_enable;
    int mvc_want = p.meanvc_enable && !svc_want;
    int rvc_want = p.rvc_enable && !svc_want && !mvc_want;
    int pcnsf_want = p.pcnsf_enable && !svc_want && !mvc_want && !rvc_want;
    int dsp_preroll_hold = 0;
    if (e->neural) {
        int rvc_ready_now = n3k0_neural_rvc_is_ready(e->neural);
        int mvc_ready_now = n3k0_neural_mvc_is_ready(e->neural);
        int svc_ready_now = n3k0_neural_svc_is_ready(e->neural);
        int pc_ready_now  = n3k0_neural_pcnsf_is_ready(e->neural);

        int rvc_qms_now = n3k0_quantize_rvc_chunk_ms(p.rvc_chunk_ms);
        int rvc_exiting = (e->rvc_dsp_skipped &&
                           (!rvc_want || !rvc_ready_now ||
                            n3k0_neural_rvc_pending_chunk_ms(e->neural) != 0 ||
                            n3k0_neural_rvc_pending_hotswap(e->neural) != 0 ||
                            (n3k0_neural_rvc_active_chunk_ms(e->neural) != rvc_qms_now &&
                             n3k0_neural_rvc_mix(e->neural) > 1e-6)));
        int mvc_exiting = (e->mvc_dsp_skipped &&
                           (!mvc_want || !mvc_ready_now ||
                            n3k0_neural_mvc_pending_hotswap(e->neural) != 0));
        int svc_cms_now = p.seedvc_chunk_ms < 200 ? 200 : (p.seedvc_chunk_ms > 600 ? 600 : p.seedvc_chunk_ms);
        int svc_exiting = (e->svc_dsp_skipped &&
                           (!svc_want || !svc_ready_now ||
                            n3k0_neural_svc_pending_chunk_ms(e->neural) != 0 ||
                            n3k0_neural_svc_pending_hotswap(e->neural) != 0 ||
                            (n3k0_neural_svc_active_chunk_ms(e->neural) != svc_cms_now &&
                             n3k0_neural_svc_mix(e->neural) > 1e-6)));
        int pc_cf_now = e->low_latency ? 4 : 6;
        int pc_exiting = (e->pcnsf_dsp_skipped &&
                          (!pcnsf_want || !pc_ready_now ||
                           n3k0_neural_pcnsf_pending_chunk_f(e->neural) != 0 ||
                           n3k0_neural_pcnsf_pending_hotswap(e->neural) != 0 ||
                           (n3k0_neural_pcnsf_active_chunk_f(e->neural) != pc_cf_now &&
                            n3k0_neural_pcnsf_mix(e->neural) > 1e-6)));
        int any_neural_exiting = rvc_exiting || mvc_exiting || svc_exiting || pc_exiting;
        int any_dsp_skipped = e->rvc_dsp_skipped || e->mvc_dsp_skipped || e->svc_dsp_skipped || e->pcnsf_dsp_skipped;
        /* Arm Pure-DSP OLA pre-roll BEFORE ps_run_ex so Block 0 of neural->DSP exit
         * already synthesizes live PSOLA audio instead of feeding 256 zeros into SFStage! */
        if (any_dsp_skipped && any_neural_exiting && e->rvc_dsp_preroll <= 0) {
            e->rvc_dsp_preroll = e->dl_len + 2 * BLOCK_SIZE;
        } else if (!any_neural_exiting) {
            if (e->rvc_dsp_preroll > 0) {
                e->rvc_dsp_skipped = 0;
                e->mvc_dsp_skipped = 0;
                e->svc_dsp_skipped = 0;
                e->pcnsf_dsp_skipped = 0;
            }
            e->rvc_dsp_preroll = 0;
        }
        dsp_preroll_hold = (e->rvc_dsp_preroll > 0);
    }
    int skip_ps_synth = (e->backend == BK_CEP && e->sw_phase == 0) ||
                        ((e->rvc_dsp_skipped || e->mvc_dsp_skipped || e->svc_dsp_skipped || e->pcnsf_dsp_skipped) &&
                         (e->rvc_dsp_preroll <= 0));
#else
    int skip_ps_synth = (e->backend == BK_CEP && e->sw_phase == 0);
#endif
    ps_run_ex(&e->ps, &pc, skip_ps_synth);
    ps_pull_ex(&e->ps, psout, BLOCK_SIZE, skip_ps_synth);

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
    if (e->tt_tick < 4) e->tt_tick++;
    if (e->tt_tick >= 4 && block_qok && block_f0 > 0.0 && block_idx >= 0) {
        e->tt_tick = 0;
        double center = ps_center(block_idx);
        int delay = (int)clampd((double)e->ps.n_in - center - TT_N * TT_DECIM * 0.5, 0.0,
                                (double)(TT_BUF - TT_N - 4) * TT_DECIM);
        int tt_freeze = (!p.auto_formant || e->spk_xfade > 0);
        if (tt_analyze(&e->tt, block_f0, delay, tt_freeze) && e->tt.last_f1 > 0.0) {
            int rw = e->tt_ring_w & 15;
            e->tt_ring[rw].pos = (int64_t)llround(center);
            e->tt_ring[rw].f1 = e->tt.last_f1;
            e->tt_ring[rw].b1 = e->tt.last_b1;
            e->tt_ring[rw].f2 = e->tt.last_f2;
            e->tt_ring[rw].b2 = e->tt.last_b2;
            e->tt_ring_w++;
            if (e->tt_ring_n < 16) e->tt_ring_n++;
        }
    }
    if (block_qok && (!pt_freeze || p.auto_formant) && e->spk_xfade == 0) {
        int pt_ready_probe = !pt_freeze && e->pt.ready && e->pt.probe_n >= 40.0;
        int tt_ready_probe = p.auto_formant && e->tt.ready && e->tt.probe_n >= 8.0;
        double df0 = pt_ready_probe ? (e->pt.probe_log2 - e->pt.est_log2) : 0.0;
        double dgm = tt_ready_probe ? (e->tt.probe_log2 - e->tt.est_log2) : 0.0;
        int same_dir = (df0 * dgm > 0.0);
        double evidence = 0.0;
        if (pt_ready_probe && tt_ready_probe) {
            if (fabs(df0) >= 0.45 && fabs(dgm) >= 0.08 && same_dir) evidence = 1.6;
            else if (fabs(dgm) >= 0.24) evidence = 1.0;
        } else if (tt_ready_probe && fabs(dgm) >= 0.24) {
            evidence = 1.0;
        } else if (pt_ready_probe && fabs(df0) >= 0.85) {
            evidence = 0.6;
        }
        if (evidence > 0.0) e->spk_cusum += evidence;
        else e->spk_cusum = fmax(0.0, e->spk_cusum - 0.5);

        if (e->spk_cusum >= 160.0) {
            e->spk_cusum = 0.0;
            e->spk_sw_count++;
            if (pt_ready_probe) pt_seed_hist(&e->pt, e->pt.probe_log2, 45.0);
            if (tt_ready_probe) {
                double from_gm = e->tt.est_log2, to_gm = e->tt.probe_log2;
                tt_seed_bins(&e->tt, to_gm, 4.0);
                e->tt.est_log2 = from_gm;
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
    const double thr_db = -24.0;
    const double knee_db = 8.0;
    const double lvl_target = p.auto_level ? pow(10.0, e->lvl_gain_db / 20.0) : 1.0;

    double *vbs = e->w_vbs, *vsf = e->w_vsf, *dryb = e->w_dryb, *gateb = e->w_gateb;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double dry = fifo_pop(&e->dry);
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

            vbs[i] = (double)mono[i];
            dryb[i] = e->dl_dry[e->dl_pos];
            e->dl_dry[e->dl_pos] = dry;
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
            vbs[i] = e->lo_blend * psout[i] + (1.0 - e->lo_blend) * dry;

            dryb[i] = e->dl_dry[e->dl_pos];
            gateb[i] = e->dl_gate[e->dl_pos];
            e->dl_dry[e->dl_pos] = dry;
            e->dl_gate[e->dl_pos] = e->gate_gain;
            e->dl_pos = (e->dl_pos + 1) % e->dl_len;
        }
    }

    int rvc_running = 0;
    int full_rvc = 0;
    int mvc_running = 0;
    int full_mvc = 0;
    int pcnsf_running = 0;
    int full_pcnsf = 0;
    int svc_running = 0;
    int full_svc = 0;
#ifndef N3K0_DSP_PURE_ONLY
    float *rvcout = e->w_rvcout;
    float *rvcmix = e->w_rvcmix;
    float *mvcout = e->w_mvcout;
    float *mvcmix = e->w_mvcmix;
    float *pcout = e->w_pcout;
    float *pcmix = e->w_pcmix;
    float *svcout = e->w_svcout;
    float *svcmix = e->w_svcmix;
    if (e->neural) {
        double rvc_sil = 0.0005;
        if (p.auto_gate && e->nf_n >= 94) {
            double capped_nf = e->noise_db < -46.0 ? e->noise_db : -46.0;
            rvc_sil = fmax(pow(10.0, (capped_nf + 8.0) / 20.0), 0.0008);
        } else if (!p.auto_gate && gate_on) {
            rvc_sil = fmax(open_thr * 0.5, 0.0005);
        }
        N3k0RvcCtl rctl = {
            .enable = rvc_want,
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
            .dsp_preroll_hold = (dsp_preroll_hold && e->rvc_dsp_skipped) ? 1 : 0,
        };
        rvc_running = n3k0_neural_rvc_process(e->neural, mono, rvcout, rvcmix, BLOCK_SIZE, e->ps.last_f0, &rctl);
        e->rvc_active_last = rvc_running;

        N3k0MeanVcCtl mctl = {
            .enable = mvc_want,
            .preset = p.meanvc_preset,
            .steps = p.meanvc_steps,
            .morph = p.meanvc_morph,
            .silence_thr = rvc_sil,
            .dsp_preroll_hold = (dsp_preroll_hold && e->mvc_dsp_skipped) ? 1 : 0,
        };
        mvc_running = n3k0_neural_mvc_process(e->neural, mono, mvcout, mvcmix, BLOCK_SIZE, &mctl);
        e->mvc_active_last = mvc_running;

        N3k0SeedVcCtl sctl = {
            .enable = svc_want,
            .steps = p.seedvc_steps,
            .cfg = p.seedvc_cfg,
            .chunk_ms = p.seedvc_chunk_ms,
            .ep_pref = p.rvc_ep,
            .silence_thr = rvc_sil,
            .dsp_preroll_hold = (dsp_preroll_hold && e->svc_dsp_skipped) ? 1 : 0,
        };
        svc_running = n3k0_neural_svc_process(e->neural, mono, svcout, svcmix, BLOCK_SIZE, &sctl);
        e->svc_active_last = svc_running;

        N3k0PcNsfCtl pctl = {
            .enable = pcnsf_want,
            .voice_mode = p.voice_mode,
            .shift_st = (p.pitch_mode == PITCH_OFF) ? 0.0 : e->cur_st,
            .formant = e->formant_cur,
            .target_hz = p.target_hz,
            .speaker_f0 = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0,
            .intonation = (p.pitch_mode == PITCH_AUTO) ? p.intonation : 1.0,
            .light = p.light,
            .low_latency = e->low_latency,
            .silence_thr = rvc_sil,
            .dsp_preroll_hold = (dsp_preroll_hold && e->pcnsf_dsp_skipped) ? 1 : 0,
        };
        pcnsf_running = n3k0_neural_pcnsf_process(e->neural, mono, pcout, pcmix, BLOCK_SIZE, e->ps.last_f0, &pctl);
        e->pcnsf_active_last = pcnsf_running;

        /* All 4 full_* predicates strictly require all 3 other neural engines to have finished fading out,
         * preventing any 1-sample hard cut during direct neural-to-neural switching! */
        full_rvc = rvc_running && !dsp_preroll_hold && !mvc_running && !svc_running && !pcnsf_running &&
                   (rvcmix[0] >= 0.999f) && (rvcmix[BLOCK_SIZE - 1] >= 0.999f);
        full_mvc = mvc_running && !dsp_preroll_hold && !rvc_running && !svc_running && !pcnsf_running &&
                   (mvcmix[0] >= 0.999f) && (mvcmix[BLOCK_SIZE - 1] >= 0.999f);
        full_svc = svc_running && !dsp_preroll_hold && !rvc_running && !mvc_running && !pcnsf_running &&
                   (svcmix[0] >= 0.999f) && (svcmix[BLOCK_SIZE - 1] >= 0.999f);
        full_pcnsf = pcnsf_running && !dsp_preroll_hold && !rvc_running && !mvc_running && !svc_running &&
                     (pcmix[0] >= 0.999f) && (pcmix[BLOCK_SIZE - 1] >= 0.999f);
    }
#endif

    /* Push Psola's output-aligned metadata into 4-block SFStage FIFO:
     *  - qmid (B-2): analysis window center for SFStage voicing/F0 cues
     *  - qout (B-3): exact block emitted from ola[0..255] (SF_LAT=768 = 3 blocks),
     *                rewound 128 samples from block midpoint to j=0 for exact GCI open-phase lock! */
    int qcur = e->sf_q_pos & 3;
    e->sf_f0_q[qcur] = e->ps.pull_f0;
    e->sf_vp_q[qcur] = e->ps.pull_vprob;
    e->sf_ph_q[qcur] = e->ps.pull_gci_phase;
    int qmid = (e->sf_q_pos - 2) & 3;
    int qout = (e->sf_q_pos - 3) & 3;
    e->sf_q_pos++;
    double sf_ps_f0 = (double)e->sf_f0_q[qmid];
    double sf_ps_vp = (double)e->sf_vp_q[qmid];
    double sf_out_f0 = (double)e->sf_f0_q[qout];
    double gci_step = (e->backend == BK_PSOLA && sf_out_f0 > 40.0) ? (2.0 * M_PI * sf_out_f0 / (double)SAMPLE_RATE) : 0.0;
    double gci_phase = 0.0;
    if (e->backend == BK_PSOLA && gci_step > 0.0) {
        gci_phase = fmod((double)e->sf_ph_q[qout] - 128.0 * gci_step, 2.0 * M_PI);
        if (gci_phase < 0.0) gci_phase += 2.0 * M_PI;
    }

    /* Look up temporally aligned (F1, B1, F2, B2) matching the exact phoneme inside SFStage */
    double al_f1 = e->tt.last_f1, al_b1 = e->tt.last_b1, al_f2 = e->tt.last_f2, al_b2 = e->tt.last_b2;
    if (e->backend == BK_PSOLA && e->tt_ring_n > 0) {
        int64_t tgt_pos = e->ps.n_in - (int64_t)e->ps.lat - 512;
        int64_t best_d = 1LL << 60;
        int best_i = -1;
        for (int ri = 0; ri < e->tt_ring_n; ri++) {
            int64_t d = llabs(e->tt_ring[ri].pos - tgt_pos);
            if (d < best_d) { best_d = d; best_i = ri; }
        }
        if (best_i >= 0 && best_d < 4800) {
            al_f1 = e->tt_ring[best_i].f1;
            al_b1 = e->tt_ring[best_i].b1;
            al_f2 = e->tt_ring[best_i].f2;
            al_b2 = e->tt_ring[best_i].b2;
        }
    }
    double tilt = (p.voice_mode == MODE_MASC) ? (1.2 * p.light) : (-2.0 * p.light);
    SFCtl sc = {
        .formant = e->formant_cur,
        .warp = p.warp,
        .light = p.light,
        .h1_target = (p.voice_mode == MODE_MASC) ? 2.0 : 13.5,
        .breath = p.breath,
        .fric = p.fric,
        .min_rms = 0.5 * open_thr,
        .adapt_light = p.auto_formant,
        .voice_mode = p.voice_mode,
        .f1 = al_f1,
        .b1 = al_b1,
        .f2 = al_f2,
        .b2 = al_b2,
        .vtl_scale = e->tt.ready ? (pow(2.0, e->tt.est_log2) / REF_MALE_GM) : 1.0,
        .gci_phase = gci_phase,
        .gci_step = gci_step,
        .use_gci_sync = (e->backend == BK_PSOLA && gci_step > 0.0),
        .ps_f0 = sf_ps_f0,
        .ps_vprob = sf_ps_vp,
        .use_ps_voicing = (e->backend == BK_PSOLA),
        .use_minph = 1,
        .tilt_db_oct = tilt,
        .track_voicing = p.auto_level,
        .spec = p.spec_enable ? &e->spec : NULL,
    };

    int skip_dsp = 0;
#ifndef N3K0_DSP_PURE_ONLY
    skip_dsp = full_rvc || full_mvc || full_svc || full_pcnsf;
    if (skip_dsp) {
        int was_any_skipped = e->rvc_dsp_skipped || e->mvc_dsp_skipped || e->svc_dsp_skipped || e->pcnsf_dsp_skipped;
        int was_np_skipped = e->rvc_dsp_skipped || e->pcnsf_dsp_skipped;
        if (!was_any_skipped) {
            sf_reset(&e->sf);
            cep_reset(&e->cep);
            svf_reset(&e->contour);
            memset(e->spec_pre_hist, 0, sizeof(e->spec_pre_hist));
            memset(e->spec_post_hist, 0, sizeof(e->spec_post_hist));
            e->spec_tick = 0;
            e->spec_was_on = 0;
        }
        if ((full_rvc || full_pcnsf) && !was_np_skipped && e->neural) {
            n3k0_neural_np_reset_state(e->neural);
        }
        e->rvc_dsp_skipped = full_rvc ? 1 : 0;
        e->mvc_dsp_skipped = full_mvc ? 1 : 0;
        e->svc_dsp_skipped = full_svc ? 1 : 0;
        e->pcnsf_dsp_skipped = full_pcnsf ? 1 : 0;
        memset(vsf, 0, sizeof(double) * BLOCK_SIZE);
    } else
#endif
    {
#ifndef N3K0_DSP_PURE_ONLY
        if (e->rvc_dsp_preroll > 0) {
            e->rvc_dsp_preroll -= BLOCK_SIZE;
            if (e->rvc_dsp_preroll <= 0) {
                e->rvc_dsp_preroll = 0;
                e->rvc_dsp_skipped = 0;
                e->mvc_dsp_skipped = 0;
                e->pcnsf_dsp_skipped = 0;
                e->svc_dsp_skipped = 0;
            }
        } else {
            e->rvc_dsp_skipped = 0;
            e->mvc_dsp_skipped = 0;
            e->pcnsf_dsp_skipped = 0;
            e->svc_dsp_skipped = 0;
        }
#endif
        if (e->backend == BK_CEP) {
            cep_process(&e->cep, vbs, vsf, &sc);
            e->applied_st = 0.0;
            e->applied_formant = e->formant_cur;
        } else {
            sf_process(&e->sf, vbs, vsf, &sc);
        }
    }

#ifndef N3K0_DSP_PURE_ONLY
    unsigned rvc_dlat = 1u, mvc_dlat = 1u, pc_dlat = 1u, svc_dlat = 1u;
    if (e->neural) {
        int rl = n3k0_neural_rvc_latency_samples(e->neural);
        rvc_dlat = (unsigned)(rl > 0 ? rl : 1);
        if (rvc_dlat >= N3K0_NEURAL_DRY_CAP - BLOCK_SIZE) rvc_dlat = N3K0_NEURAL_DRY_CAP - BLOCK_SIZE - 1;
        int ml = n3k0_neural_mvc_latency_samples(e->neural);
        mvc_dlat = (unsigned)(ml > 0 ? ml : 1);
        if (mvc_dlat >= N3K0_NEURAL_DRY_CAP - BLOCK_SIZE) mvc_dlat = N3K0_NEURAL_DRY_CAP - BLOCK_SIZE - 1;
        int pl = n3k0_neural_pcnsf_latency_samples(e->neural);
        pc_dlat = (unsigned)(pl > 0 ? pl : 1);
        if (pc_dlat >= N3K0_NEURAL_DRY_CAP - BLOCK_SIZE) pc_dlat = N3K0_NEURAL_DRY_CAP - BLOCK_SIZE - 1;
        int sl = n3k0_neural_svc_latency_samples(e->neural);
        svc_dlat = (unsigned)(sl > 0 ? sl : 1);
        if (svc_dlat >= N3K0_NEURAL_DRY_CAP - BLOCK_SIZE) svc_dlat = N3K0_NEURAL_DRY_CAP - BLOCK_SIZE - 1;
    }
#endif

    for (int i = 0; i < BLOCK_SIZE; i++) {
        double dry = dryb[i];
        double gate = gateb[i];

#ifndef N3K0_DSP_PURE_ONLY
        if (rvc_running && rvc_dry_ring) {
            unsigned ridx = (e->rvc_dry_pos - (unsigned)(BLOCK_SIZE - i) - rvc_dlat) & N3K0_NEURAL_DRY_MASK;
            e->w_yrvc[i] = rvcout[i];
            e->w_rvc_dry[i] = rvc_dry_ring[ridx];
        }
        if (mvc_running && rvc_dry_ring) {
            unsigned midx = (e->rvc_dry_pos - (unsigned)(BLOCK_SIZE - i) - mvc_dlat) & N3K0_NEURAL_DRY_MASK;
            e->w_ymvc[i] = mvcout[i];
            e->w_mvc_dry[i] = rvc_dry_ring[midx];
        }
        if (svc_running && rvc_dry_ring) {
            unsigned sidx = (e->rvc_dry_pos - (unsigned)(BLOCK_SIZE - i) - svc_dlat) & N3K0_NEURAL_DRY_MASK;
            e->w_ysvc[i] = svcout[i];
            e->w_svc_dry[i] = rvc_dry_ring[sidx];
        }
        if (pcnsf_running && rvc_dry_ring) {
            unsigned pidx = (e->rvc_dry_pos - (unsigned)(BLOCK_SIZE - i) - pc_dlat) & N3K0_NEURAL_DRY_MASK;
            e->w_ypc[i] = pcout[i];
            e->w_pc_dry[i] = rvc_dry_ring[pidx];
        }
#endif

        if (skip_dsp) {
            e->w_ydsp[i] = 0.0f;
            e->w_dsp_dry[i] = 0.0f;
            e->w_dsp_gate[i] = 1.0f;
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
            double v = svf_run(&e->contour, vsf[i]) * gate;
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
            e->w_ydsp[i] = (float)(v * e->sw_gain);
            e->w_dsp_dry[i] = (float)(dry * e->sw_gain);
            e->w_dsp_gate[i] = (float)gate;
        }
    }

    double wet_blend[BLOCK_SIZE];
#ifndef N3K0_DSP_PURE_ONLY
    /* Blend MeanVC2 (16k) and Seed-VC v2 (22.05k) into the pre-FlashSR signal so FlashSR v2
     * seamlessly restores studio air (7.3-24 kHz for MeanVC2, 10.2-24 kHz for Seed-VC v2)
     * when neural_polish=1 (zero click on live crossfade!). */
    if (mvc_running && !full_rvc && !full_pcnsf) {
        if (full_mvc) {
            memcpy(e->w_ydsp, e->w_ymvc, sizeof(float) * BLOCK_SIZE);
            memcpy(e->w_dsp_dry, e->w_mvc_dry, sizeof(float) * BLOCK_SIZE);
            for (int i = 0; i < BLOCK_SIZE; i++) e->w_dsp_gate[i] = 1.0f;
        } else {
            for (int i = 0; i < BLOCK_SIZE; i++) {
                double m = (double)mvcmix[i];
                e->w_ydsp[i] = (float)((1.0 - m) * (double)e->w_ydsp[i] + m * (double)e->w_ymvc[i]);
                e->w_dsp_dry[i] = (float)((1.0 - m) * (double)e->w_dsp_dry[i] + m * (double)e->w_mvc_dry[i]);
                e->w_dsp_gate[i] = (float)((1.0 - m) * (double)e->w_dsp_gate[i] + m);
            }
        }
    }
    if (svc_running && !full_rvc && !full_mvc && !full_pcnsf) {
        if (full_svc) {
            memcpy(e->w_ydsp, e->w_ysvc, sizeof(float) * BLOCK_SIZE);
            memcpy(e->w_dsp_dry, e->w_svc_dry, sizeof(float) * BLOCK_SIZE);
            for (int i = 0; i < BLOCK_SIZE; i++) e->w_dsp_gate[i] = 1.0f;
        } else {
            for (int i = 0; i < BLOCK_SIZE; i++) {
                double m = (double)svcmix[i];
                e->w_ydsp[i] = (float)((1.0 - m) * (double)e->w_ydsp[i] + m * (double)e->w_ysvc[i]);
                e->w_dsp_dry[i] = (float)((1.0 - m) * (double)e->w_dsp_dry[i] + m * (double)e->w_svc_dry[i]);
                e->w_dsp_gate[i] = (float)((1.0 - m) * (double)e->w_dsp_gate[i] + m);
            }
        }
    }
    double np_mix_0 = e->neural ? n3k0_neural_np_mix(e->neural) : 0.0;
    if (!(full_rvc || full_pcnsf) && e->neural) {
        int np_vmode = (full_mvc || (mvc_running && mvcmix[BLOCK_SIZE - 1] > 0.5f))
                           ? 2
                           : ((full_svc || (svc_running && svcmix[BLOCK_SIZE - 1] > 0.5f)) ? 0 : p.voice_mode);
        n3k0_neural_np_process(e->neural, e->w_ydsp, BLOCK_SIZE, p.neural_polish, np_vmode);
    }
    double np_mix_1 = e->neural ? n3k0_neural_np_mix(e->neural) : 0.0;
    int np_dlen = e->neural ? n3k0_neural_np_active_lat(e->neural) : 1;
    if (np_dlen < 1) np_dlen = 1;
    if (np_dlen > N3K0_NP_LAT_PIPE) np_dlen = N3K0_NP_LAT_PIPE;
    int np_avail_now = e->neural ? n3k0_neural_np_is_available(e->neural) : 0;
    float *np_dry_delay = e->neural ? n3k0_neural_np_dry_delay_buf(e->neural) : NULL;

    for (int i = 0; i < BLOCK_SIZE; i++) {
        float d_in = (full_rvc || full_pcnsf) ? 0.0f : e->w_dsp_dry[i];
        float g_in = (full_rvc || full_pcnsf) ? 1.0f : e->w_dsp_gate[i];
        float d_del = d_in;
        float g_del = g_in;
        if (np_dry_delay) {
            d_del = np_dry_delay[e->np_dry_pos];
            np_dry_delay[e->np_dry_pos] = d_in;
            g_del = e->np_gate_delay[e->np_dry_pos];
            e->np_gate_delay[e->np_dry_pos] = g_in;
            if (++e->np_dry_pos >= np_dlen) e->np_dry_pos = 0;
        }
        float d_dsp = d_in;
        float g_dsp = g_in;
        if (!(full_rvc || full_pcnsf) && np_avail_now) {
            double m_np = np_mix_0 + (np_mix_1 - np_mix_0) * ((double)(i + 1) / (double)BLOCK_SIZE);
            if (m_np >= 1.0 - 1e-6) {
                d_dsp = d_del;
                g_dsp = g_del;
            } else if (m_np > 1e-6) {
                double g_dry = m_np < 0.5 ? (1.0 - 2.0 * m_np) : 0.0;
                double g_hyb = m_np > 0.5 ? (2.0 * m_np - 1.0) : 0.0;
                d_dsp = (float)(g_hyb * (double)d_del + g_dry * (double)d_in);
                g_dsp = (float)(g_hyb * (double)g_del + g_dry * (double)g_in);
            }
        }
        double y_sig = (double)e->w_ydsp[i];
        double d_al = (double)d_dsp;
        double g_al = (double)g_dsp;
        /* Blend PC-NSF first, then RVC on top, so RVC <-> PC-NSF crossfades smoothly with zero hard cut! */
        if (full_pcnsf) {
            y_sig = (double)e->w_ypc[i];
            d_al = (double)e->w_pc_dry[i];
            g_al = 1.0;
        } else if (pcnsf_running) {
            double mp = (double)pcmix[i];
            y_sig = (1.0 - mp) * y_sig + mp * (double)e->w_ypc[i];
            d_al = (1.0 - mp) * d_al + mp * (double)e->w_pc_dry[i];
            g_al = (1.0 - mp) * g_al + mp;
        }
        if (full_rvc) {
            y_sig = (double)e->w_yrvc[i];
            d_al = (double)e->w_rvc_dry[i];
            g_al = 1.0;
        } else if (rvc_running) {
            double mr = (double)rvcmix[i];
            y_sig = (1.0 - mr) * y_sig + mr * (double)e->w_yrvc[i];
            d_al = (1.0 - mr) * d_al + mr * (double)e->w_rvc_dry[i];
            g_al = (1.0 - mr) * g_al + mr;
        }
        e->dry_aligned[i] = (float)d_al;
        e->gate_aligned[i] = (float)g_al;
        wet_blend[i] = isfinite(y_sig) ? y_sig : 0.0;
    }
#else
    (void)rvc_running;
    (void)full_rvc;
    (void)mvc_running;
    (void)full_mvc;
    (void)pcnsf_running;
    (void)full_pcnsf;
    (void)svc_running;
    (void)full_svc;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        e->dry_aligned[i] = e->w_dsp_dry[i];
        e->gate_aligned[i] = e->w_dsp_gate[i];
        wet_blend[i] = isfinite(e->w_ydsp[i]) ? (double)e->w_ydsp[i] : 0.0;
    }
#endif

    /* ---- Unified Post-Blend Studio Mastering Stage (active in Pure DSP AND ALL 4 neural engines!) ---- */
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double v = wet_blend[i];
        v = svf_run(&e->body, v);
        v = svf_run(&e->pres, v);
        v = svf_run(&e->air, v);
        e->w_vbuf[i] = v;
    }
    deesser_block(&e->deess, e->w_vbuf, BLOCK_SIZE, p.sib_db, skip_dsp ? 1.0 : e->formant_cur,
                  p.voice_mode, SAMPLE_RATE);

    double blk_gr_min = 0.0;
    double blk_post_sq = 0.0;
    double y_post_spec[BLOCK_SIZE];
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double v = e->w_vbuf[i];
        e->sm_comp += 0.002 * (p.comp - e->sm_comp);
        if (e->sm_comp > 0.001) {
            const double ratio = 1.0 + 2.0 * e->sm_comp;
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
            v *= pow(10.0, (gr + 3.0 * e->sm_comp) / 20.0);
        } else if (e->comp_env > 1e-9) {
            e->comp_env *= comp_rel;
        }

        e->sm_makeup += 0.002 * (tgt_mk - e->sm_makeup);
        e->sm_wet += 0.002 * (p.wet - e->sm_wet);
        e->byp += 0.002 * ((p.bypass ? 1.0 : 0.0) - e->byp);

        v *= e->sm_makeup;
        blk_post_sq += v * v;
        double vk = kw_run(&e->kw, v);
        if (skip_dsp || gateb[i] > 0.5) {
            e->lvl_acc += vk * vk;
            e->lvl_n++;
        }
        e->lvl_sm += 0.0005 * (lvl_target - e->lvl_sm);
        v *= e->lvl_sm;
        y_post_spec[i] = v;

        double d_al = (double)e->dry_aligned[i];
        double g_al = (double)e->gate_aligned[i];
        double y_sig = e->sm_wet * v + (1.0 - e->sm_wet) * (d_al * g_al);
        if (e->byp > 1e-6) y_sig = (1.0 - e->byp) * y_sig + e->byp * d_al;
        if (!isfinite(y_sig)) y_sig = 0.0;
        out[i] = (float)y_sig;
    }
    e->comp_gr_db = 0.70 * e->comp_gr_db + 0.30 * blk_gr_min;

    /* Live 32-band Pre/Post Spectrum in neural modes (reuses idle SFStage 2048-pt RFFT at zero alloc!) */
    if (skip_dsp && p.spec_enable) {
        if (!e->spec_was_on) {
            memset(e->spec_pre_hist, 0, sizeof(e->spec_pre_hist));
            memset(e->spec_post_hist, 0, sizeof(e->spec_post_hist));
            e->spec_tick = 0;
            e->spec_was_on = 1;
        }
        memmove(e->spec_pre_hist, e->spec_pre_hist + BLOCK_SIZE, sizeof(float) * (SF_WIN - BLOCK_SIZE));
        memmove(e->spec_post_hist, e->spec_post_hist + BLOCK_SIZE, sizeof(float) * (SF_WIN - BLOCK_SIZE));
        for (int i = 0; i < BLOCK_SIZE; i++) {
            e->spec_pre_hist[SF_WIN - BLOCK_SIZE + i] = e->dry_aligned[i];
            e->spec_post_hist[SF_WIN - BLOCK_SIZE + i] = (float)y_post_spec[i];
        }
        if ((++e->spec_tick & 1) == 0) {
            for (int n = 0; n < SF_WIN; n++) e->sf.xbuf[n] = (double)e->spec_pre_hist[n] * e->sf.win[n];
            memset(e->sf.xbuf + SF_WIN, 0, sizeof(double) * (SF_N - SF_WIN));
            n3k0_rfft_fwd(&e->sf.rfft, e->sf.xbuf, e->sf.xre, e->sf.xim);
            for (int k = 0; k < SF_NB; k++)
                e->sf.pre_pow[k] = e->sf.xre[k] * e->sf.xre[k] + e->sf.xim[k] * e->sf.xim[k];
            n3k0_spec_update_band(e->spec.pre_db, e->sf.pre_pow, SF_NB, SAMPLE_RATE);

            for (int n = 0; n < SF_WIN; n++) e->sf.xbuf[n] = (double)e->spec_post_hist[n] * e->sf.win[n];
            memset(e->sf.xbuf + SF_WIN, 0, sizeof(double) * (SF_N - SF_WIN));
            n3k0_rfft_fwd(&e->sf.rfft, e->sf.xbuf, e->sf.xre, e->sf.xim);
            for (int k = 0; k < SF_NB; k++)
                e->sf.post_pow[k] = e->sf.xre[k] * e->sf.xre[k] + e->sf.xim[k] * e->sf.xim[k];
            n3k0_spec_update_band(e->spec.post_db, e->sf.post_pow, SF_NB, SAMPLE_RATE);
        }
    } else {
        e->spec_was_on = 0;
    }

    const double lim_rel = exp(-1.0 / (0.065 * SAMPLE_RATE));
    const double mute_tgt = p.mute ? 0.0 : 1.0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        double y = isfinite(out[i]) ? (double)out[i] : 0.0;
        y = lim_run(&e->lim, y, ceil_lin, lim_rel);
        e->sm_mute += 0.012 * (mute_tgt - e->sm_mute);
        if (e->sm_mute < 0.9999) y *= e->sm_mute;
        out[i] = (float)y;
        e->m_out_sq += y * y;
        if (fabs(y) > e->m_peak) e->m_peak = fabs(y);
    }

    /* Require genuine speech energy (> -32 dBFS) in neural modes so breaths/pauses never boost noise floor */
    int lvl_voiced = skip_dsp ? (blk_post_sq > 6.3e-4 * (double)BLOCK_SIZE)
                              : ((e->backend == BK_CEP) ? e->cep.voiced : e->sf.voiced);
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

/* ------------------------------------------------------------------ */
/* Single Source of Truth: Latency, Telemetry & Offline Stats         */
/* ------------------------------------------------------------------ */
unsigned n3k0_engine_calc_dsp_latency(const N3k0Engine *e) {
    if (!e) return 0u;
    unsigned dn_lat = 0u;
#ifndef N3K0_DSP_PURE_ONLY
    if (e->neural && n3k0_neural_gtcrn_is_available(e->neural) &&
        (n3k0_neural_gtcrn_is_active(e->neural) || e->last_dn_delay >= (unsigned)N3K0_GT_LAT)) {
        dn_lat = n3k0_neural_gtcrn_latency(e->neural);
    } else
#endif
    if (e->dn.active || e->last_dn_delay == DN_HOP) {
        dn_lat = DN_HOP;
    }

#ifndef N3K0_DSP_PURE_ONLY
    /* Priority matches n3k0_engine_process & initial_offline_latency: svc > mvc > rvc > pcnsf */
    int neural_bypass_np = 0;
    unsigned base_lat = e->latency;
    if (e->neural && e->svc_active_last && n3k0_neural_svc_mix(e->neural) > 0.5 &&
        n3k0_neural_svc_latency_samples(e->neural) > 0) {
        base_lat = (unsigned)n3k0_neural_svc_latency_samples(e->neural);
    } else if (e->neural && e->mvc_active_last && n3k0_neural_mvc_mix(e->neural) > 0.5 &&
               n3k0_neural_mvc_latency_samples(e->neural) > 0) {
        base_lat = (unsigned)n3k0_neural_mvc_latency_samples(e->neural);
    } else if (e->neural && e->rvc_active_last && n3k0_neural_rvc_mix(e->neural) > 0.5 &&
               n3k0_neural_rvc_latency_samples(e->neural) > 0) {
        base_lat = (unsigned)n3k0_neural_rvc_latency_samples(e->neural);
        neural_bypass_np = 1;
    } else if (e->neural && e->pcnsf_active_last && n3k0_neural_pcnsf_mix(e->neural) > 0.5 &&
               n3k0_neural_pcnsf_latency_samples(e->neural) > 0) {
        base_lat = (unsigned)n3k0_neural_pcnsf_latency_samples(e->neural);
        neural_bypass_np = 1;
    }
    unsigned lat = base_lat + dn_lat;
    if (!neural_bypass_np && e->neural && n3k0_neural_np_is_available(e->neural) &&
        n3k0_neural_np_mix(e->neural) > 0.5) {
        int npl = n3k0_neural_np_active_lat(e->neural);
        if (npl > 0) lat += (unsigned)npl;
    }
    return lat;
#else
    return e->latency + dn_lat;
#endif
}

unsigned n3k0_engine_calc_initial_offline_latency(const N3k0Engine *e) {
    if (!e) return 0u;
    const Params *p = &e->audio_p;
    unsigned dn_lat = 0u;
    if (p->denoise > 0.001) {
#ifndef N3K0_DSP_PURE_ONLY
        if (p->denoise_mode == 1 && e->neural && n3k0_neural_gtcrn_is_available(e->neural)) {
            dn_lat = n3k0_neural_gtcrn_latency(e->neural);
        } else
#endif
        {
            dn_lat = DN_HOP;
        }
    }
#ifndef N3K0_DSP_PURE_ONLY
    int svc_off_on = (e->neural && p->seedvc_enable && n3k0_neural_svc_is_ready(e->neural));
    int mvc_off_on = (!svc_off_on && e->neural && p->meanvc_enable && n3k0_neural_mvc_is_ready(e->neural));
    int rvc_off_on = (!svc_off_on && !mvc_off_on && e->neural && p->rvc_enable && n3k0_neural_rvc_is_ready(e->neural));
    int pc_off_on  = (!svc_off_on && !mvc_off_on && !rvc_off_on && e->neural && p->pcnsf_enable &&
                      n3k0_neural_pcnsf_is_ready(e->neural));
    unsigned base_lat = svc_off_on ? (unsigned)n3k0_neural_svc_latency_samples(e->neural)
                      : mvc_off_on ? (unsigned)n3k0_neural_mvc_latency_samples(e->neural)
                      : rvc_off_on ? (unsigned)n3k0_neural_rvc_latency_samples(e->neural)
                      : pc_off_on  ? (unsigned)n3k0_neural_pcnsf_latency_samples(e->neural)
                                   : e->latency;
    unsigned np_lat = (!(rvc_off_on || pc_off_on) && e->neural && n3k0_neural_np_is_available(e->neural) && p->neural_polish)
                          ? (unsigned)n3k0_neural_np_active_lat(e->neural)
                          : 0u;
    return base_lat + dn_lat + np_lat;
#else
    return e->latency + dn_lat;
#endif
}

double n3k0_engine_estimate_ready_lat_ms(const N3k0Engine *e, double io_samples) {
    if (!e) return 0.0;
    int np_init_en = __atomic_load_n(&e->rt_np_en, __ATOMIC_ACQUIRE);
    double dn_init = (double)n3k0_load_f32_bits(&e->rt_dn_bits);
    int dn_mode_init = __atomic_load_n(&e->rt_dn_mode, __ATOMIC_ACQUIRE);
    double np_ready_ms = 0.0;
    double dn_ready_ms = 0.0;
    double base_samples = (double)e->latency;
#ifndef N3K0_DSP_PURE_ONLY
    int neural_bypass_np = 0;
    if (e->neural) {
        int svc_en = __atomic_load_n(&e->rt_svc_en, __ATOMIC_ACQUIRE);
        int mvc_en = __atomic_load_n(&e->rt_mvc_en, __ATOMIC_ACQUIRE);
        int rvc_en = __atomic_load_n(&e->rt_rvc_en, __ATOMIC_ACQUIRE);
        int pc_en  = __atomic_load_n(&e->rt_pcnsf_en, __ATOMIC_ACQUIRE);
        if (svc_en && n3k0_neural_svc_is_ready(e->neural) &&
            n3k0_neural_svc_latency_samples(e->neural) > 0) {
            base_samples = (double)n3k0_neural_svc_latency_samples(e->neural);
        } else if (mvc_en && n3k0_neural_mvc_is_ready(e->neural) &&
                   n3k0_neural_mvc_latency_samples(e->neural) > 0) {
            base_samples = (double)n3k0_neural_mvc_latency_samples(e->neural);
        } else if (rvc_en && n3k0_neural_rvc_is_ready(e->neural) &&
                   n3k0_neural_rvc_latency_samples(e->neural) > 0) {
            base_samples = (double)n3k0_neural_rvc_latency_samples(e->neural);
            neural_bypass_np = 1;
        } else if (pc_en && n3k0_neural_pcnsf_is_ready(e->neural) &&
                   n3k0_neural_pcnsf_latency_samples(e->neural) > 0) {
            base_samples = (double)n3k0_neural_pcnsf_latency_samples(e->neural);
            neural_bypass_np = 1;
        }
        if (!neural_bypass_np && n3k0_neural_np_is_available(e->neural) && np_init_en) {
            np_ready_ms = 1000.0 * (double)n3k0_neural_np_active_lat(e->neural) / (double)SAMPLE_RATE;
        }
    }
    if (dn_init > 0.001) {
        dn_ready_ms = (dn_mode_init == 1 && e->neural && n3k0_neural_gtcrn_is_available(e->neural))
                          ? (1000.0 * (double)n3k0_neural_gtcrn_latency(e->neural) / (double)SAMPLE_RATE)
                          : (1000.0 * (double)DN_HOP / (double)SAMPLE_RATE);
    }
#else
    (void)np_init_en; (void)dn_mode_init;
    if (dn_init > 0.001) dn_ready_ms = 1000.0 * (double)DN_HOP / (double)SAMPLE_RATE;
#endif
    return 1000.0 * (base_samples + io_samples) / (double)SAMPLE_RATE + e->extra_lat_ms + np_ready_ms +
           dn_ready_ms;
}

void n3k0_engine_set_extra_lat_ms(N3k0Engine *e, double extra_lat_ms) {
    if (e) e->extra_lat_ms = extra_lat_ms;
}

void n3k0_engine_set_io_stats(N3k0Engine *e, double io_lat_samples, uint32_t io_xruns) {
    if (!e) return;
    e->io_lat_samples = io_lat_samples;
    e->io_xruns = io_xruns;
}

int n3k0_engine_can_drop_silence(const N3k0Engine *e) {
    return e ? (!e->det_open && e->byp < 0.01) : 1;
}

const float *n3k0_engine_dry_aligned(const N3k0Engine *e) {
    return e ? e->dry_aligned : NULL;
}

void n3k0_engine_set_f0dump(N3k0Engine *e, FILE *fp) {
    if (e) e->ps.f0dump = fp;
}

int n3k0_engine_snapshot_telemetry(N3k0Engine *e, uint64_t seq, int force, N3k0FullTelemetry *out) {
    if (!e || !out) return 0;
    if (force ? (e->m_blocks <= 0) : (e->m_blocks < 8)) return 0;

    double n = (double)e->m_blocks * (double)BLOCK_SIZE;
    double pitch_prog = e->pt.ready ? 1.0 : (double)e->pt.init_n / PT_INIT_N;
    double timbre_prog = e->tt.ready ? e->tt.conf : 0.0;
    double prof_conf = 0.0;
    if (e->pt.ready && e->tt.ready) prof_conf = fmin(clampd(e->pt.n_eff / 200.0, 0.0, 1.0), e->tt.conf);
    else if (e->pt.ready) prof_conf = clampd(e->pt.n_eff / 200.0, 0.0, 1.0);
    else if (e->tt.ready) prof_conf = e->tt.conf;

    /* Runs on RT audio thread right after n3k0_engine_process(): read e->audio_p directly
     * so telemetry stays 100% consistent with the just-processed block (zero 1-block skew). */
    int np_en = e->audio_p.neural_polish ? 1 : 0;
    double dn_s = e->audio_p.denoise;
    int dn_mode = e->audio_p.denoise_mode;
    int spec_en = e->audio_p.spec_enable ? 1 : 0;
    int rvc_en = e->audio_p.rvc_enable ? 1 : 0;

    double np_lat_ms = 0.0;
    int np_state = 0;
    double dn_lat_ms = 0.0;
    double dn_att_db = 0.0;
    int rvc_st = 0;
    double rvc_ms = 0.0;
    int rvc_ep = 0;
    int rvc_sr = 0;
    int rvc_lat_samples = 0;

#ifndef N3K0_DSP_PURE_ONLY
    if (e->neural) {
        int np_avail = n3k0_neural_np_is_available(e->neural);
        double np_mix = n3k0_neural_np_mix(e->neural);
        if (np_avail && np_mix > 0.01) {
            np_lat_ms = 1000.0 * (double)n3k0_neural_np_active_lat(e->neural) / (double)SAMPLE_RATE;
        }
        if (np_avail && np_mix > 0.5) np_state = 1;
        else if (n3k0_neural_np_init_tried(e->neural) && !np_avail && np_en) np_state = -1;

        if (dn_s > 0.001) {
            if (dn_mode == 1 && n3k0_neural_gtcrn_is_available(e->neural)) {
                dn_lat_ms = 1000.0 * (double)n3k0_neural_gtcrn_latency(e->neural) / (double)SAMPLE_RATE;
                dn_att_db = n3k0_neural_gtcrn_last_att_db(e->neural);
            } else {
                dn_lat_ms = 1000.0 * (double)DN_HOP / (double)SAMPLE_RATE;
                dn_att_db = e->dn.last_att_db;
            }
        }

        int rvc_ready = n3k0_neural_rvc_is_ready(e->neural);
        int rvc_loading = n3k0_neural_rvc_is_loading(e->neural);
        int rvc_failed = n3k0_neural_rvc_is_failed(e->neural);
        int mvc_en = e->audio_p.meanvc_enable ? 1 : 0;
        int mvc_ready = n3k0_neural_mvc_is_ready(e->neural);
        int mvc_loading = n3k0_neural_mvc_is_loading(e->neural);
        int mvc_failed = n3k0_neural_mvc_is_failed(e->neural);
        int mvc_active = (mvc_ready && mvc_en && n3k0_neural_mvc_mix(e->neural) > 0.5);
        int svc_en = e->audio_p.seedvc_enable ? 1 : 0;
        int svc_ready = n3k0_neural_svc_is_ready(e->neural);
        int svc_loading = n3k0_neural_svc_is_loading(e->neural);
        int svc_failed = n3k0_neural_svc_is_failed(e->neural);
        int svc_active = (svc_ready && svc_en && n3k0_neural_svc_mix(e->neural) > 0.5);
        int rvc_active = (rvc_ready && rvc_en && n3k0_neural_rvc_mix(e->neural) > 0.5);
        int pc_en = e->audio_p.pcnsf_enable ? 1 : 0;
        int pc_ready = n3k0_neural_pcnsf_is_ready(e->neural);
        int pc_loading = n3k0_neural_pcnsf_is_loading(e->neural);
        int pc_failed = n3k0_neural_pcnsf_is_failed(e->neural);
        int pc_active = (pc_ready && pc_en && n3k0_neural_pcnsf_mix(e->neural) > 0.5 &&
                         !svc_active && !mvc_active && !rvc_active);

        if (pc_active) {
            np_state = 2;
            np_lat_ms = 0.0;
        } else if (pc_en && !svc_active && !mvc_active && !rvc_active && pc_loading) {
            np_state = 3;
        } else if (pc_en && !svc_active && !mvc_active && !rvc_active && pc_failed) {
            np_state = -1;
        }

        if (svc_active || (svc_en && (svc_loading || svc_failed || svc_ready))) {
            if (svc_loading) rvc_st = 3;
            else if (svc_active) rvc_st = 1;
            else if (svc_ready) rvc_st = 2;
            else if (svc_failed) rvc_st = -1;
            rvc_ms = n3k0_neural_svc_last_ms(e->neural);
            rvc_ep = n3k0_neural_svc_ep_active(e->neural);
            rvc_sr = 22050;
            rvc_lat_samples = n3k0_neural_svc_latency_samples(e->neural);
        } else if (mvc_active || (mvc_en && (mvc_loading || mvc_failed || mvc_ready))) {
            if (mvc_loading) rvc_st = 3;
            else if (mvc_active) rvc_st = 1;
            else if (mvc_ready) rvc_st = 2;
            else if (mvc_failed) rvc_st = -1;
            rvc_ms = n3k0_neural_mvc_last_ms(e->neural);
            rvc_ep = n3k0_neural_mvc_ep_active(e->neural);
            rvc_sr = 16000;
            rvc_lat_samples = n3k0_neural_mvc_latency_samples(e->neural);
        } else if (pc_active) {
            rvc_ms = n3k0_neural_pcnsf_last_ms(e->neural);
            rvc_ep = n3k0_neural_pcnsf_ep_active(e->neural);
            rvc_sr = 44100;
            rvc_lat_samples = n3k0_neural_pcnsf_latency_samples(e->neural);
        } else {
            if (rvc_loading) rvc_st = 3;
            else if (rvc_ready && rvc_en && n3k0_neural_rvc_mix(e->neural) > 0.5) rvc_st = 1;
            else if (rvc_ready) rvc_st = 2;
            else if (rvc_failed) rvc_st = -1;
            rvc_ms = n3k0_neural_rvc_last_ms(e->neural);
            rvc_ep = n3k0_neural_rvc_ep_active(e->neural);
            rvc_sr = n3k0_neural_rvc_sr(e->neural);
            rvc_lat_samples = n3k0_neural_rvc_latency_samples(e->neural);
        }
    } else
#endif
    {
        (void)np_en; (void)rvc_en;
        if (dn_s > 0.001) {
            dn_lat_ms = 1000.0 * (double)DN_HOP / (double)SAMPLE_RATE;
            dn_att_db = e->dn.last_att_db;
        }
    }

    double io_samples = (e->io_lat_samples > 0.0)
                            ? e->io_lat_samples
                            : (
#ifdef _WIN32
                                  (e->low_latency ? 2.0 : 3.0)
#else
                                  (e->low_latency ? 1.5 : 2.0)
#endif
                                  * (double)BLOCK_SIZE);
    double total_lat_ms = (rvc_st == 1 && rvc_lat_samples > 0)
                              ? (1000.0 * ((double)rvc_lat_samples + io_samples) / (double)SAMPLE_RATE +
                                 e->extra_lat_ms + ((rvc_sr == 16000 || rvc_sr == 22050) ? np_lat_ms : 0.0) + dn_lat_ms)
                              : ((np_state == 2 && rvc_lat_samples > 0)
                                     ? (1000.0 * ((double)rvc_lat_samples + io_samples) / (double)SAMPLE_RATE +
                                        e->extra_lat_ms + dn_lat_ms)
                                     : (1000.0 * ((double)e->latency + io_samples) / (double)SAMPLE_RATE +
                                        e->extra_lat_ms + np_lat_ms + dn_lat_ms));

    memset(out, 0, sizeof(*out));
    out->seq = seq;
    out->in_db = 10.0 * log10(e->m_in_sq / n + 1e-12);
    out->in_pk_db = 20.0 * log10(e->m_in_peak + 1e-9);
    out->out_db = 10.0 * log10(e->m_out_sq / n + 1e-12);
    out->out_pk_db = 20.0 * log10(e->m_peak + 1e-9);
    out->gate_gain = e->gate_gain;
    out->f0_hz = (double)e->ps.last_f0;
    out->f0_est_hz = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0;
    out->cur_st = e->cur_st;
    out->pready = e->pt.ready;
    out->pprog = pitch_prog;
    out->formant_cur = e->formant_cur;
    out->timbre_est = e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0;
    out->tprog = timbre_prog;
    out->gthr_db = e->gate_thr_db;
    out->noise_db = e->noise_db;
    out->lvl_gain_db = e->lvl_gain_db;
    out->contour_st = e->contour_st;
    out->h1_boost_db = e->backend == BK_CEP ? e->cep.h1_boost_db : e->sf.h1_boost_db;
    out->lat_ms = total_lat_ms;
    out->backend = e->backend;
    out->vbins = e->tt.n_vbins;
    out->spk_sw = e->spk_sw_count;
    out->h12_ema = e->backend == BK_CEP ? e->cep.h12_ema : e->sf.h12_ema;
    out->prof_conf = prof_conf;
    out->relearn_epoch = e->relearn_epoch;
    out->np_state = np_state;
    out->f1_hz = e->tt.last_f1;
    out->f2_hz = e->tt.last_f2;
    out->denoise = dn_s;
    out->denoise_mode = dn_mode;
    out->dn_att_db = dn_att_db;
    out->comp_gr_db = e->comp_gr_db;
    out->rvc_state = rvc_st;
    out->rvc_ms = rvc_ms;
    out->rvc_ep = rvc_ep;
    out->rvc_sr = rvc_sr;
    out->io_xruns = e->io_xruns;
    out->spec_valid = spec_en ? 1 : 0;
    if (spec_en) {
        for (int b = 0; b < N3K0_SPEC_BANDS; b++) {
            out->spec_pre[b] = e->spec.pre_db[b];
            out->spec_post[b] = e->spec.post_db[b];
        }
    }

    e->m_in_sq = e->m_in_peak = e->m_out_sq = e->m_peak = 0.0;
    e->m_blocks = 0;
    return 1;
}

int n3k0_engine_snapshot_dsp_telemetry(N3k0Engine *e, N3k0Telemetry *out) {
    if (!e || !out || e->m_blocks < 8) return 0;
    double n = (double)e->m_blocks * (double)BLOCK_SIZE;
    unsigned lat = n3k0_engine_calc_dsp_latency(e);
    memset(out, 0, sizeof(*out));
    out->in_db = 10.0 * log10(e->m_in_sq / n + 1e-12);
    out->out_db = 10.0 * log10(e->m_out_sq / n + 1e-12);
    out->f0_hz = (double)e->ps.last_f0;
    out->f0_est_hz = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0;
    out->applied_st = e->applied_st;
    out->applied_formant = e->applied_formant;
    out->latency_ms = 1000.0 * (double)lat / (double)SAMPLE_RATE;
    out->gate_gain = e->gate_gain;
    out->comp_gr_db = e->comp_gr_db;
    out->voiced = (e->backend == BK_CEP) ? e->cep.voiced : (e->ps.last_f0 > 0.0f);
    e->m_in_sq = e->m_out_sq = e->m_peak = e->m_in_peak = 0.0;
    e->m_blocks = 0;
    return 1;
}

void n3k0_engine_fill_offline_stats(const N3k0Engine *e, N3k0OfflineStats *out) {
    if (!e || !out) return;
    int rvc_fin = 0, mvc_fin = 0, svc_fin = 0, pc_fin = 0;
#ifndef N3K0_DSP_PURE_ONLY
    rvc_fin = (e->neural && e->rvc_active_last && n3k0_neural_rvc_mix(e->neural) > 0.5) ? 1 : 0;
    mvc_fin = (e->neural && e->mvc_active_last && n3k0_neural_mvc_mix(e->neural) > 0.5) ? 1 : 0;
    svc_fin = (e->neural && e->svc_active_last && n3k0_neural_svc_mix(e->neural) > 0.5) ? 1 : 0;
    pc_fin  = (e->neural && e->pcnsf_active_last && n3k0_neural_pcnsf_mix(e->neural) > 0.5) ? 1 : 0;
#endif
    unsigned fin_lat = n3k0_engine_calc_dsp_latency(e);
    out->f0_est = e->pt.ready ? pow(2.0, e->pt.est_log2) : 0.0;
    out->timbre = e->tt.ready ? pow(2.0, e->tt.est_log2) : 0.0;
    out->shift_st = e->cur_st;
    out->formant = e->formant_cur;
    out->noise_db = e->noise_db;
    out->gthr_db = e->gate_thr_db;
    out->lvl_gain_db = e->lvl_gain_db;
    out->sf_voiced = e->backend == BK_CEP ? (double)e->cep.voiced_frames / (e->cep.frames + 1)
                                          : (double)e->sf.voiced_frames / (e->sf.frames + 1);
    out->sf_fric = e->backend == BK_CEP ? (double)e->cep.fric_frames / (e->cep.frames + 1)
                                        : (double)e->sf.fric_frames / (e->sf.frames + 1);
    out->h12_ema = e->backend == BK_CEP ? e->cep.h12_ema : e->sf.h12_ema;
    out->h1_boost_db = e->backend == BK_CEP ? e->cep.h1_boost_db : e->sf.h1_boost_db;
    out->ps_voiced = (double)e->ps.voiced_frames / (e->ps.frames + 1);
    out->last_f1 = e->tt.last_f1;
    out->last_f2 = e->tt.last_f2;
    out->underflows_dry = e->dry.underflows;
    out->ps_underflows = e->ps.underflows;
    out->final_latency_samples = fin_lat;
    out->backend = svc_fin ? 4 : (mvc_fin ? 3 : (rvc_fin ? 2 : (pc_fin ? 5 : (e->backend == BK_PSOLA ? 1 : 0))));
    out->ps_lat = e->ps.lat;
    out->vbins = e->tt.n_vbins;
    out->spk_sw = e->spk_sw_count;
#ifndef N3K0_DSP_PURE_ONLY
    if (e->neural) {
        out->rvc_ms = svc_fin ? n3k0_neural_svc_last_ms(e->neural)
                    : mvc_fin ? n3k0_neural_mvc_last_ms(e->neural)
                    : pc_fin  ? n3k0_neural_pcnsf_last_ms(e->neural)
                              : n3k0_neural_rvc_last_ms(e->neural);
        out->np_ready = n3k0_neural_np_is_available(e->neural) ? 1 : 0;
        out->gtcrn_ready = n3k0_neural_gtcrn_is_available(e->neural) ? 1 : 0;
        out->rvc_ready = svc_fin ? n3k0_neural_svc_is_ready(e->neural)
                       : mvc_fin ? n3k0_neural_mvc_is_ready(e->neural)
                       : pc_fin  ? n3k0_neural_pcnsf_is_ready(e->neural)
                                 : n3k0_neural_rvc_is_ready(e->neural);
        out->rvc_sr = svc_fin ? 22050 : (mvc_fin ? 16000 : (pc_fin ? 44100 : n3k0_neural_rvc_sr(e->neural)));
    }
#endif
}

int n3k0_engine_gtcrn_is_available(const N3k0Engine *e) {
#ifndef N3K0_DSP_PURE_ONLY
    return (e && e->neural) ? n3k0_neural_gtcrn_is_available(e->neural) : 0;
#else
    (void)e;
    return 0;
#endif
}

int n3k0_engine_gtcrn_is_active(const N3k0Engine *e) {
#ifndef N3K0_DSP_PURE_ONLY
    return (e && e->neural) ? n3k0_neural_gtcrn_is_active(e->neural) : 0;
#else
    (void)e;
    return 0;
#endif
}

void n3k0_engine_test_set_gtcrn_available(N3k0Engine *e, int avail) {
#ifndef N3K0_DSP_PURE_ONLY
    if (e && e->neural) n3k0_neural_gtcrn_set_available_test(e->neural, avail);
#else
    (void)e; (void)avail;
#endif
}
