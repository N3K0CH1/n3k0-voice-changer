/* ------------------------------------------------------------------ */
/* Tier-2 Neural Studio Pre-Denoiser: Streaming GTCRN (524 KB ONNX)   */
/* Causal grouped temporal convolutional recurrent network (48K params)*/
/* operating at 16 kHz (512-pt sqrt-Hann STFT, 256-sample = 16 ms hop)*/
/* with clean 48<->16 kHz linear-phase 3x polyphase resampling AND    */
/* phase-coherent 8-24 kHz high-band preservation (attenuates high-   */
/* frequency keyboard clicks / hiss while keeping full 48 kHz air).   */
/*                                                                     */
/* Runs in ~0.32 ms / 16 ms frame (~2% of 1 CPU core) via ort_shared. */
/* Exact latency when enabled: GT_LAT = 1304 samples (~27.17 ms).      */
/* ------------------------------------------------------------------ */
#ifndef N3K0_GTCRN_DENOISE_H
#define N3K0_GTCRN_DENOISE_H

#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef __linux__
#include <sys/resource.h>
#endif
#include "dsp_math.h"
#include "ort_shared.h"
#include "n3k0_log.h"
#include "n3k0_wake.h"

#define GT_N 512
#define GT_HOP16 256
#define GT_HOP48 (GT_HOP16 * 3) /* 768 samples @ 48 kHz = 3 * BLOCK_SIZE */
#define GT_NB (GT_N / 2 + 1)    /* 257 */
#define GT_FIR_TAPS 25          /* symmetric linear-phase 3x LPF (delay = 12 samples @ 48 kHz) */
#define GT_FIR_HALF 12
/* Exact latency: 2*256 (3-block frame fill) + 768 (16ms STFT OLA) + 24 (dec+int FIR) = 1304 */
#define GT_LAT 1304
/* 1-block (+5.33 ms = 16x margin over 0.32 ms GTCRN) pipelined live harvest -> 1560 samples (32.50 ms, -10.67 ms!) */
#define GT_LAT_PIPE (GT_LAT + 256)
#define GT_CONV_LEN (2 * 1 * 16 * 16 * 33) /* 16896 */
#define GT_TRA_LEN (2 * 3 * 1 * 1 * 16)    /* 96 */
#define GT_INTER_LEN (2 * 1 * 33 * 16)     /* 1056 */

typedef struct {
    int available;
    int init_tried;
    int active;
    int dirty_state;
    int use_pipe;
    pthread_mutex_t load_lock;
    int load_lock_init;
    pthread_t load_th;
    int load_started;
    int loading;
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtSessionOptions *opts;
    OrtSession *sess;
    OrtMemoryInfo *mem_info;

    /* Lock-free single-slot pipelined worker for live RT safety (zero ONNX on RT audio thread!) */
    pthread_t work_th;
    int work_started; /* atomic */
    int work_stop;    /* atomic */
    N3k0Wake work_wake;
    uint32_t job_seq;         /* atomic: RT increments after filling job_in / prime_ring */
    uint32_t done_seq;        /* atomic: worker writes == job_seq after filling done_out */
    uint32_t expected_seq;    /* RT-owned */
    uint32_t reset_gen;       /* atomic: RT increments on reset */
    uint32_t worker_reset_gen;/* worker-owned */
    int job_is_prime;         /* RT writes before job_seq++ */
    int harvest_pending;      /* RT-owned: 1 when worker job is in flight (harvested 1 block = 5.33 ms later!) */
    float job_in[GT_HOP48];
    float prime_ring[4096];
    uint64_t prime_ring_pos;
    float done_out[GT_HOP48];        /* normal hop output OR prime frame f=2 [p0-1560..p0-793] */
    uint32_t done_att_bits;   /* atomic IEEE-754 float */
    int prime_pending;        /* RT-owned: async prime in flight */
    int prime_retries;        /* RT-owned: retry cap under heavy CPU load */
    int prime_backoff_blocks; /* RT-owned: cooldown blocks after prime retries exhausted */

    N3k0RFFT rfft;
    double win[GT_N];
    float fir[GT_FIR_TAPS];

    /* 48 kHz -> 16 kHz decimator & 3x polyphase interpolator (doubled rings: zero memmove!) */
    float dec_hist[GT_FIR_TAPS * 2];
    int dec_pos;
    float int_hist[16 * 2]; /* 16-sample 16 kHz ring (covers 9 non-zero taps per phase!) */
    int int_pos;
    float fir_up3[3][9];    /* pre-scaled 3-phase polyphase upsampler taps (3x faster than zero-stuffed FIR!) */
    int fir_up3_len[3];
    float in48_buf[GT_HOP48];
    int in48_fill;
    float out48_buf[GT_HOP48];
    int out48_pos;
    int out48_ready;
    int skip_warmup_hops; /* RT-owned: discard 1 catching-up hop after deadline miss to avoid STFT seam */

    /* RT-owned 4096-sample raw delay ring for lock-free wet/dry blending */
    float rt_dry_ring[4096];
    uint64_t rt_dry_pos;
    double miss_fade;

    /* Worker/sync-owned delayed raw 48 kHz ring matching GT_LAT for HF preservation */
    float raw_delay[4096];
    unsigned raw_pos;
    float lp_delay[4096];
    unsigned lp_pos;

    /* 16 kHz STFT/ISTFT state */
    double stft_hist[GT_N];
    double stft_ola[GT_N];
    double xwin[GT_N];
    double xre[GT_NB], xim[GT_NB];
    double tmp_re[GT_N / 2], tmp_im[GT_N / 2];

    /* Persistent GTCRN recurrent caches */
    float mix_in[GT_NB * 2];
    float conv_cache[GT_CONV_LEN];
    float tra_cache[GT_TRA_LEN];
    float inter_cache[GT_INTER_LEN];

    double hf_gain_sm;
    double worker_att_db; /* worker/sync-owned (eliminates RT vs worker race on last_att_db) */
    double last_att_db;   /* RT/telemetry-owned */
} GtcrnDenoiser;

static inline unsigned gtcrn_latency_samples(const GtcrnDenoiser *g) {
    if (g && __atomic_load_n(&g->use_pipe, __ATOMIC_ACQUIRE) &&
        __atomic_load_n(&g->work_started, __ATOMIC_ACQUIRE))
        return (unsigned)GT_LAT_PIPE;
    return (unsigned)GT_LAT;
}

static inline void gtcrn_wake_worker(GtcrnDenoiser *g) {
    n3k0_wake_signal(&g->work_wake);
}

static void gtcrn_reset_worker_state(GtcrnDenoiser *g) {
    memset(g->dec_hist, 0, sizeof(g->dec_hist));
    g->dec_pos = 0;
    memset(g->int_hist, 0, sizeof(g->int_hist));
    g->int_pos = 0;
    memset(g->raw_delay, 0, sizeof(g->raw_delay));
    memset(g->lp_delay, 0, sizeof(g->lp_delay));
    memset(g->stft_hist, 0, sizeof(g->stft_hist));
    memset(g->stft_ola, 0, sizeof(g->stft_ola));
    memset(g->conv_cache, 0, sizeof(g->conv_cache));
    memset(g->tra_cache, 0, sizeof(g->tra_cache));
    memset(g->inter_cache, 0, sizeof(g->inter_cache));
    g->raw_pos = 0;
    g->lp_pos = 0;
    g->hf_gain_sm = 1.0;
}

static void gtcrn_reset(GtcrnDenoiser *g) {
    memset(g->in48_buf, 0, sizeof(g->in48_buf));
    memset(g->out48_buf, 0, sizeof(g->out48_buf));
    memset(g->rt_dry_ring, 0, sizeof(g->rt_dry_ring));
    g->in48_fill = 0;
    g->out48_pos = 0;
    g->out48_ready = 0;
    g->rt_dry_pos = 0;
    g->miss_fade = 1.0;
    g->expected_seq = 0;
    g->harvest_pending = 0;
    g->skip_warmup_hops = 0;
    g->prime_pending = 0;
    g->prime_retries = 0;
    g->prime_backoff_blocks = 0;
    g->last_att_db = 0.0;
    g->active = 0;
    g->dirty_state = 0;
    if (g->use_pipe && __atomic_load_n(&g->work_started, __ATOMIC_ACQUIRE)) {
        __atomic_add_fetch(&g->reset_gen, 1u, __ATOMIC_RELEASE);
    } else {
        gtcrn_reset_worker_state(g);
    }
}

static void gtcrn_init_tables(GtcrnDenoiser *g) {
    n3k0_rfft_init(&g->rfft, GT_N);
    for (int n = 0; n < GT_N; n++) {
        g->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / GT_N));
    }
    /* 25-tap Blackman-windowed sinc LPF @ 7.2 kHz (for clean 3x decimation/interpolation) */
    double fc = 7200.0 / 48000.0;
    double sum = 0.0;
    for (int k = 0; k < GT_FIR_TAPS; k++) {
        double x = (double)(k - GT_FIR_HALF);
        double sc = (fabs(x) < 1e-9) ? (2.0 * fc) : (sin(2.0 * M_PI * fc * x) / (M_PI * x));
        double w = 0.42 - 0.50 * cos(2.0 * M_PI * k / (GT_FIR_TAPS - 1)) +
                   0.08 * cos(4.0 * M_PI * k / (GT_FIR_TAPS - 1));
        g->fir[k] = (float)(sc * w);
        sum += g->fir[k];
    }
    for (int k = 0; k < GT_FIR_TAPS; k++) g->fir[k] = (float)(g->fir[k] / sum);
    /* Pre-split symmetric 25-tap FIR into 3 polyphase branches (k = ph + 3*j) for 3x faster 16->48k upsampling!
     * Exact match to zero-stuffed convolution with z[i] = (i%3==0) ? 3*out16[i/3] : 0, delay = 12 samples @ 48 kHz:
     *   At 48k output index i = 3*m + ph (ph in 0,1,2), the newest 16k sample pushed into int_hist at index m
     *   aligns with tap index (GT_FIR_TAPS - 1 - ph) = 24 - ph, descending in steps of 3! */
    memset(g->fir_up3, 0, sizeof(g->fir_up3));
    for (int ph = 0; ph < 3; ph++) {
        int ntap = (GT_FIR_TAPS - 1 - ph) / 3 + 1; /* ph=0: 9 taps (0,3..24), ph=1: 8 (2,5..23), ph=2: 8 (1,4..22) */
        g->fir_up3_len[ph] = ntap;
        int k0 = (GT_FIR_TAPS - 1 - ph) - 3 * (ntap - 1);
        for (int j = 0; j < ntap; j++) {
            g->fir_up3[ph][j] = 3.0f * g->fir[k0 + 3 * j];
        }
    }
}

static int gtcrn_validate_tensor_f32(const OrtApi *api, const OrtValue *val, size_t expect_elems) {
    if (!api || !val) return 0;
    OrtTensorTypeAndShapeInfo *info = NULL;
    OrtStatus *st = api->GetTensorTypeAndShape(val, &info);
    if (st || !info) {
        if (st) api->ReleaseStatus(st);
        return 0;
    }
    ONNXTensorElementDataType etype = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
    size_t n_el = 0;
    OrtStatus *s1 = api->GetTensorElementType(info, &etype);
    OrtStatus *s2 = api->GetTensorShapeElementCount(info, &n_el);
    api->ReleaseTensorTypeAndShapeInfo(info);
    int ok = (!s1 && !s2 && etype == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT && n_el == expect_elems);
    if (s1) api->ReleaseStatus(s1);
    if (s2) api->ReleaseStatus(s2);
    return ok;
}

static void gtcrn_run_frame(GtcrnDenoiser *g, const float *in48, float *out48);

static void *gtcrn_worker_loop(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    GtcrnDenoiser *g = (GtcrnDenoiser *)arg;
    uint32_t last_seq = 0;
    while (!__atomic_load_n(&g->work_stop, __ATOMIC_ACQUIRE)) {
        uint32_t jseq = __atomic_load_n(&g->job_seq, __ATOMIC_ACQUIRE);
        if (jseq != last_seq) {
            last_seq = jseq;
            uint32_t rgen = __atomic_load_n(&g->reset_gen, __ATOMIC_ACQUIRE);
            if (rgen != g->worker_reset_gen) {
                gtcrn_reset_worker_state(g);
                g->worker_reset_gen = rgen;
            }
            if (g->job_is_prime) {
                gtcrn_reset_worker_state(g);
                const uint64_t rpos = g->prime_ring_pos;
                /* Prime 3 frames [-3, -2, -1] ending at p0 = rpos:
                 *   f=0,1 warm recurrent caches & STFT OLA;
                 *   f=2: [p0-768..p0-1] -> done_out [p0-1560..p0-793], exact for delta in {0, 256, 512}! */
                const uint64_t hist_need = (uint64_t)(3 * GT_HOP48);
                for (int k = 0; k < GT_FIR_TAPS; k++) {
                    uint64_t back = hist_need + (uint64_t)(GT_FIR_TAPS - k);
                    float v = (back <= rpos) ? g->prime_ring[(rpos - back) & 4095u] : 0.0f;
                    g->dec_hist[k] = v;
                    g->dec_hist[k + GT_FIR_TAPS] = v;
                }
                g->dec_pos = 0;
                float chunk[GT_HOP48];
                float discard[GT_HOP48];
                for (int f = 0; f < 3; f++) {
                    uint64_t start_back = (uint64_t)((3 - f) * GT_HOP48);
                    for (int i = 0; i < GT_HOP48; i++) {
                        uint64_t back = start_back - (uint64_t)i;
                        chunk[i] = (back <= rpos) ? g->prime_ring[(rpos - back) & 4095u] : 0.0f;
                    }
                    float *dst = (f < 2) ? discard : g->done_out;
                    gtcrn_run_frame(g, chunk, dst);
                }
            } else {
                gtcrn_run_frame(g, g->job_in, g->done_out);
            }
            float att = (float)g->worker_att_db;
            uint32_t bits = 0;
            memcpy(&bits, &att, sizeof(bits));
            __atomic_store_n(&g->done_att_bits, bits, __ATOMIC_RELEASE);
            __atomic_store_n(&g->done_seq, jseq, __ATOMIC_RELEASE);
            continue;
        }
        n3k0_wake_wait_ms(&g->work_wake, 200);
    }
    return NULL;
}

static int gtcrn_start_worker_if_pipe(GtcrnDenoiser *g) {
    if (!g->use_pipe || __atomic_load_n(&g->work_started, __ATOMIC_ACQUIRE)) return 0;
    if (n3k0_wake_init(&g->work_wake) != 0) return -1;
    __atomic_store_n(&g->work_stop, 0, __ATOMIC_RELEASE);
    if (pthread_create(&g->work_th, NULL, gtcrn_worker_loop, g) == 0) {
        __atomic_store_n(&g->work_started, 1, __ATOMIC_RELEASE);
        return 0;
    } else {
        n3k0_wake_close(&g->work_wake);
        return -1;
    }
}

static int gtcrn_load_session(GtcrnDenoiser *g) {
    gtcrn_init_tables(g);
    char model_path[1024];
    if (n3k0_find_asset("assets/models/gtcrn_simple.onnx", model_path, sizeof(model_path)) != 0) {
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
        return -1;
    }
    if (!n3k0_ort_acquire(&g->api, &g->env, &g->mem_info, &g->lib)) {
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
        return -1;
    }
    OrtStatus *st = g->api->CreateSessionOptions(&g->opts);
    if (st) {
        g->api->ReleaseStatus(st);
        n3k0_ort_release();
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
        return -1;
    }
    n3k0_ort_configure_options(g->api, g->lib, g->opts, N3K0_EP_CPU, 1);
    st = n3k0_ort_create_session_utf8(g->api, g->env, model_path, g->opts, &g->sess);
    if (st) {
        g->api->ReleaseStatus(st);
        g->api->ReleaseSessionOptions(g->opts);
        g->opts = NULL;
        n3k0_ort_release();
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
        return -1;
    }
    /* Warmup Run() on the loader thread + strict output type/shape validation so the RT audio thread
     * never pays cold ORT arena/kernel allocation or reads OOB from a mismatched model. */
    gtcrn_reset(g);
    const int64_t sh_mix[4] = {1, GT_NB, 1, 2};
    const int64_t sh_conv[5] = {2, 1, 16, 16, 33};
    const int64_t sh_tra[5] = {2, 3, 1, 1, 16};
    const int64_t sh_inter[4] = {2, 1, 33, 16};
    OrtValue *wins[4] = {NULL, NULL, NULL, NULL};
    OrtValue *wouts[4] = {NULL, NULL, NULL, NULL};
    int wok = 1;
    OrtStatus *wst = NULL;
    if (wok && (wst = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->mix_in, sizeof(g->mix_in), sh_mix, 4,
                                                             ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &wins[0])))
        wok = 0;
    if (wok && (wst = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->conv_cache, sizeof(g->conv_cache),
                                                             sh_conv, 5, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &wins[1])))
        wok = 0;
    if (wok && (wst = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->tra_cache, sizeof(g->tra_cache), sh_tra, 5,
                                                             ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &wins[2])))
        wok = 0;
    if (wok && (wst = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->inter_cache, sizeof(g->inter_cache),
                                                             sh_inter, 4, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &wins[3])))
        wok = 0;
    static const char *w_in_names[4] = {"mix", "conv_cache", "tra_cache", "inter_cache"};
    static const char *w_out_names[4] = {"enh", "conv_cache_out", "tra_cache_out", "inter_cache_out"};
    if (wok) {
        wst = g->api->Run(g->sess, NULL, w_in_names, (const OrtValue *const *)wins, 4, w_out_names, 4, wouts);
        if (wst) wok = 0;
    }
    if (wst) g->api->ReleaseStatus(wst);
    if (wok) {
        wok = gtcrn_validate_tensor_f32(g->api, wouts[0], (size_t)(GT_NB * 2)) &&
              gtcrn_validate_tensor_f32(g->api, wouts[1], (size_t)GT_CONV_LEN) &&
              gtcrn_validate_tensor_f32(g->api, wouts[2], (size_t)GT_TRA_LEN) &&
              gtcrn_validate_tensor_f32(g->api, wouts[3], (size_t)GT_INTER_LEN);
    }
    for (int k = 0; k < 4; k++) {
        if (wins[k]) g->api->ReleaseValue(wins[k]);
        if (wouts[k]) g->api->ReleaseValue(wouts[k]);
    }
    if (!wok) {
        n3k0_logf(N3K0_LOG_WARN, "GTCRN warmup/shape validation failed; falling back to Bark DSP");
        g->api->ReleaseSession(g->sess);
        g->api->ReleaseSessionOptions(g->opts);
        g->sess = NULL;
        g->opts = NULL;
        n3k0_ort_release();
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
        return -1;
    }
    gtcrn_reset(g);
    if (__atomic_load_n(&g->use_pipe, __ATOMIC_ACQUIRE) && gtcrn_start_worker_if_pipe(g) != 0) {
        n3k0_logf(N3K0_LOG_WARN, "GTCRN async worker creation failed; falling back to Bark DSP");
        g->api->ReleaseSession(g->sess);
        g->api->ReleaseSessionOptions(g->opts);
        g->sess = NULL;
        g->opts = NULL;
        n3k0_ort_release();
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
        return -1;
    }
    __atomic_store_n(&g->available, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
    n3k0_logf(N3K0_LOG_INFO, "Neural Denoiser ready (GTCRN, 16ms hop, 48kHz HF-preserving%s)",
              __atomic_load_n(&g->work_started, __ATOMIC_ACQUIRE) ? ", async-pipelined" : "");
    return 0;
}

static void gtcrn_init_struct(GtcrnDenoiser *g, int use_pipe) {
    memset(g, 0, sizeof(*g));
    n3k0_wake_reset(&g->work_wake);
    __atomic_store_n(&g->use_pipe, use_pipe ? 1 : 0, __ATOMIC_RELEASE);
    if (pthread_mutex_init(&g->load_lock, NULL) == 0) {
        g->load_lock_init = 1;
    }
}

/* Synchronous load after gtcrn_init_struct() — never re-zeros or re-initializes load_lock. */
static int gtcrn_load_sync_ex(GtcrnDenoiser *g, int use_pipe) {
    if (g->load_lock_init) pthread_mutex_lock(&g->load_lock);
    if (__atomic_load_n(&g->init_tried, __ATOMIC_ACQUIRE) ||
        __atomic_load_n(&g->loading, __ATOMIC_ACQUIRE) ||
        g->load_started) {
        int ok = __atomic_load_n(&g->available, __ATOMIC_ACQUIRE) ? 0 : -1;
        if (g->load_lock_init) pthread_mutex_unlock(&g->load_lock);
        return ok;
    }
    __atomic_store_n(&g->use_pipe, use_pipe ? 1 : 0, __ATOMIC_RELEASE);
    __atomic_store_n(&g->loading, 1, __ATOMIC_RELEASE);
    if (g->load_lock_init) pthread_mutex_unlock(&g->load_lock);
    int rc = gtcrn_load_session(g);
    __atomic_store_n(&g->loading, 0, __ATOMIC_RELEASE);
    return rc;
}

static void *gtcrn_loader_thread(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    GtcrnDenoiser *g = (GtcrnDenoiser *)arg;
    gtcrn_load_session(g);
    __atomic_store_n(&g->loading, 0, __ATOMIC_RELEASE);
    return NULL;
}

/* Non-blocking background loader for live toggles (never stalls the real-time audio thread!). */
static void gtcrn_start_load_async_ex(GtcrnDenoiser *g, int use_pipe) {
    if (g->load_lock_init) pthread_mutex_lock(&g->load_lock);
    if (__atomic_load_n(&g->init_tried, __ATOMIC_ACQUIRE) ||
        __atomic_load_n(&g->loading, __ATOMIC_ACQUIRE) ||
        g->load_started) {
        if (g->load_lock_init) pthread_mutex_unlock(&g->load_lock);
        return;
    }
    __atomic_store_n(&g->loading, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&g->use_pipe, use_pipe ? 1 : 0, __ATOMIC_RELEASE);
    if (pthread_create(&g->load_th, NULL, gtcrn_loader_thread, g) == 0) {
        g->load_started = 1;
    } else {
        __atomic_store_n(&g->loading, 0, __ATOMIC_RELEASE);
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
    }
    if (g->load_lock_init) pthread_mutex_unlock(&g->load_lock);
}

static void gtcrn_start_load_async(GtcrnDenoiser *g) {
    gtcrn_start_load_async_ex(g, 1);
}

static void gtcrn_free(GtcrnDenoiser *g) {
    int join_loader = 0;
    pthread_t lth;
    if (g->load_lock_init) pthread_mutex_lock(&g->load_lock);
    __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
    if (g->load_started) {
        join_loader = 1;
        lth = g->load_th;
        g->load_started = 0;
    }
    if (g->load_lock_init) pthread_mutex_unlock(&g->load_lock);
    if (join_loader) {
        pthread_join(lth, NULL);
    }
    if (__atomic_load_n(&g->work_started, __ATOMIC_ACQUIRE)) {
        __atomic_store_n(&g->work_stop, 1, __ATOMIC_RELEASE);
        gtcrn_wake_worker(g);
        pthread_join(g->work_th, NULL);
        __atomic_store_n(&g->work_started, 0, __ATOMIC_RELEASE);
    }
    n3k0_wake_close(&g->work_wake);
    int avail = __atomic_load_n(&g->available, __ATOMIC_ACQUIRE);
    if (avail || g->sess || g->opts) {
        if (g->api) {
            if (g->sess) g->api->ReleaseSession(g->sess);
            if (g->opts) g->api->ReleaseSessionOptions(g->opts);
        }
        g->mem_info = NULL; /* shared pinned mem_info owned by ort_shared */
        g->sess = NULL;
        g->opts = NULL;
        if (avail) n3k0_ort_release();
        __atomic_store_n(&g->available, 0, __ATOMIC_RELEASE);
    }
    if (g->load_lock_init) {
        pthread_mutex_destroy(&g->load_lock);
        g->load_lock_init = 0;
    }
}

static void gtcrn_run_frame(GtcrnDenoiser *g, const float *in48, float *out48) {
    /* 1) 48 kHz -> 16 kHz linear-phase FIR decimation (doubled ring: zero memmove!) */
    double in16[GT_HOP16];
    for (int i = 0; i < GT_HOP48; i++) {
        float x = isfinite(in48[i]) ? in48[i] : 0.0f;
        int dp = g->dec_pos;
        g->dec_hist[dp] = x;
        g->dec_hist[dp + GT_FIR_TAPS] = x;
        dp++;
        if (dp >= GT_FIR_TAPS) dp = 0;
        g->dec_pos = dp;
        const float *dh = g->dec_hist + dp;
        float lp = 0.0f;
        for (int k = 0; k < GT_FIR_TAPS; k++) lp += g->fir[k] * dh[k];
        /* dh[GT_FIR_HALF] is in48 aligned with lp (exact 12-sample FIR delay) */
        g->raw_delay[g->raw_pos & 4095] = dh[GT_FIR_HALF];
        g->lp_delay[g->lp_pos & 4095] = lp;
        g->raw_pos++;
        g->lp_pos++;
        if ((i % 3) == 0) in16[i / 3] = (double)lp;
    }

    /* 2) 512-pt sqrt-Hann STFT @ 16 kHz */
    memmove(g->stft_hist, g->stft_hist + GT_HOP16, sizeof(double) * (GT_N - GT_HOP16));
    memcpy(g->stft_hist + GT_N - GT_HOP16, in16, sizeof(double) * GT_HOP16);
    for (int i = 0; i < GT_N; i++) g->xwin[i] = g->stft_hist[i] * g->win[i];
    n3k0_rfft_fwd(&g->rfft, g->xwin, g->xre, g->xim);

    double mix_hf_e = 1e-12;
    for (int k = 0; k < GT_NB; k++) {
        g->mix_in[2 * k] = (float)g->xre[k];
        g->mix_in[2 * k + 1] = (float)g->xim[k];
        if (k >= 128 && k <= 235) mix_hf_e += g->xre[k] * g->xre[k] + g->xim[k] * g->xim[k];
    }

    /* 3) Execute GTCRN ONNX step */
    const int64_t sh_mix[4] = {1, GT_NB, 1, 2};
    const int64_t sh_conv[5] = {2, 1, 16, 16, 33};
    const int64_t sh_tra[5] = {2, 3, 1, 1, 16};
    const int64_t sh_inter[4] = {2, 1, 33, 16};
    OrtValue *ins[4] = {NULL, NULL, NULL, NULL};
    OrtValue *outs[4] = {NULL, NULL, NULL, NULL};
    int ok = 1;
    OrtStatus *st = NULL;

    if (ok && (st = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->mix_in, sizeof(g->mix_in), sh_mix, 4,
                                                          ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[0])))
        ok = 0;
    if (ok && (st = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->conv_cache, sizeof(g->conv_cache), sh_conv,
                                                          5, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[1])))
        ok = 0;
    if (ok && (st = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->tra_cache, sizeof(g->tra_cache), sh_tra, 5,
                                                          ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[2])))
        ok = 0;
    if (ok && (st = g->api->CreateTensorWithDataAsOrtValue(g->mem_info, g->inter_cache, sizeof(g->inter_cache),
                                                          sh_inter, 4, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[3])))
        ok = 0;

    static const char *in_names[4] = {"mix", "conv_cache", "tra_cache", "inter_cache"};
    static const char *out_names[4] = {"enh", "conv_cache_out", "tra_cache_out", "inter_cache_out"};
    if (ok) {
        st = g->api->Run(g->sess, NULL, in_names, (const OrtValue *const *)ins, 4, out_names, 4, outs);
        if (st) ok = 0;
    }
    if (st) g->api->ReleaseStatus(st);

    double enh_hf_e = 1e-12;
    int ran_ok = 0;
    if (ok && outs[0] && outs[1] && outs[2] && outs[3] &&
        gtcrn_validate_tensor_f32(g->api, outs[0], (size_t)(GT_NB * 2)) &&
        gtcrn_validate_tensor_f32(g->api, outs[1], (size_t)GT_CONV_LEN) &&
        gtcrn_validate_tensor_f32(g->api, outs[2], (size_t)GT_TRA_LEN) &&
        gtcrn_validate_tensor_f32(g->api, outs[3], (size_t)GT_INTER_LEN)) {
        float *enh_p = NULL, *c_p = NULL, *t_p = NULL, *i_p = NULL;
        OrtStatus *s0 = g->api->GetTensorMutableData(outs[0], (void **)&enh_p);
        OrtStatus *s1 = g->api->GetTensorMutableData(outs[1], (void **)&c_p);
        OrtStatus *s2 = g->api->GetTensorMutableData(outs[2], (void **)&t_p);
        OrtStatus *s3 = g->api->GetTensorMutableData(outs[3], (void **)&i_p);
        if (!s0 && !s1 && !s2 && !s3 && enh_p && c_p && t_p && i_p) {
            for (int k = 0; k < GT_NB; k++) {
                double er = isfinite(enh_p[2 * k]) ? (double)enh_p[2 * k] : 0.0;
                double ei = isfinite(enh_p[2 * k + 1]) ? (double)enh_p[2 * k + 1] : 0.0;
                g->xre[k] = er;
                g->xim[k] = ei;
                if (k >= 128 && k <= 235) enh_hf_e += er * er + ei * ei;
            }
            for (int k = 0; k < GT_CONV_LEN; k++) g->conv_cache[k] = isfinite(c_p[k]) ? c_p[k] : 0.0f;
            for (int k = 0; k < GT_TRA_LEN; k++) g->tra_cache[k] = isfinite(t_p[k]) ? t_p[k] : 0.0f;
            for (int k = 0; k < GT_INTER_LEN; k++) g->inter_cache[k] = isfinite(i_p[k]) ? i_p[k] : 0.0f;
            ran_ok = 1;
        }
        if (s0) g->api->ReleaseStatus(s0);
        if (s1) g->api->ReleaseStatus(s1);
        if (s2) g->api->ReleaseStatus(s2);
        if (s3) g->api->ReleaseStatus(s3);
    }
    if (!ran_ok) enh_hf_e = mix_hf_e;
    for (int k = 0; k < 4; k++) {
        if (ins[k]) g->api->ReleaseValue(ins[k]);
        if (outs[k]) g->api->ReleaseValue(outs[k]);
    }

    /* 4) ISTFT + OLA @ 16 kHz */
    n3k0_rfft_inv(&g->rfft, g->xre, g->xim, g->xwin, g->tmp_re, g->tmp_im);
    for (int i = 0; i < GT_N; i++) g->stft_ola[i] += g->xwin[i] * g->win[i];
    double out16[GT_HOP16];
    for (int i = 0; i < GT_HOP16; i++) out16[i] = g->stft_ola[i];
    memmove(g->stft_ola, g->stft_ola + GT_HOP16, sizeof(double) * (GT_N - GT_HOP16));
    memset(g->stft_ola + GT_N - GT_HOP16, 0, sizeof(double) * GT_HOP16);

    /* Track upper-speech gain (4-7.3 kHz) to gently clean 8-24 kHz HF air without killing /s/! */
    double hf_ratio = sqrt(enh_hf_e / mix_hf_e);
    if (hf_ratio > 1.0) hf_ratio = 1.0;
    if (hf_ratio < 0.03) hf_ratio = 0.03;
    double hf_a = (hf_ratio > g->hf_gain_sm) ? 0.55 : 0.25;
    g->hf_gain_sm += hf_a * (hf_ratio - g->hf_gain_sm);
    g->worker_att_db = 20.0 * log10(g->hf_gain_sm + 1e-6);

    /* 5) 16 kHz -> 48 kHz 3-phase polyphase FIR interpolation (zero memmove, 3x fewer MACs!) + HF residual */
    for (int m = 0; m < GT_HOP16; m++) {
        float s16 = (float)out16[m];
        int ip = g->int_pos;
        g->int_hist[ip] = s16;
        g->int_hist[ip + 16] = s16;
        ip = (ip + 1) & 15;
        g->int_pos = ip;
        const float *ih = g->int_hist + ip; /* chronological [oldest..newest] of length 16; newest at ih[15] */
        for (int ph = 0; ph < 3; ph++) {
            int i = 3 * m + ph;
            int ntap = g->fir_up3_len[ph];
            const float *taps = g->fir_up3[ph];
            const float *src = ih + (16 - ntap);
            float lo48 = 0.0f;
            for (int j = 0; j < ntap; j++) lo48 += taps[j] * src[j];
            unsigned idx = (g->raw_pos - (unsigned)(2 * GT_HOP48 - i) - (unsigned)GT_FIR_HALF) & 4095;
            float hf48 = g->raw_delay[idx] - g->lp_delay[idx];
            out48[i] = lo48 + (float)(g->hf_gain_sm * (double)hf48);
        }
    }
}

/* Pre-prime GTCRN synchronously (offline mode) from a 4096-sample ring so mid-stream toggles
 * and async load completions start at full COLA with zero silence gap. */
static void gtcrn_prime(GtcrnDenoiser *g, const float *ring4096, uint64_t ring_pos) {
    if (!__atomic_load_n(&g->available, __ATOMIC_ACQUIRE) || !ring4096 || ring_pos == 0u) return;
    gtcrn_reset(g);
    const uint64_t hist_need = (uint64_t)(2 * GT_HOP48);
    for (int k = 0; k < GT_FIR_TAPS; k++) {
        uint64_t back = hist_need + (uint64_t)(GT_FIR_TAPS - k);
        float v = (back <= ring_pos) ? ring4096[(ring_pos - back) & 4095u] : 0.0f;
        g->dec_hist[k] = v;
        g->dec_hist[k + GT_FIR_TAPS] = v;
    }
    g->dec_pos = 0;
    float chunk[GT_HOP48];
    for (int f = 0; f < 2; f++) {
        uint64_t start_back = (uint64_t)((2 - f) * GT_HOP48);
        for (int i = 0; i < GT_HOP48; i++) {
            uint64_t back = start_back - (uint64_t)i;
            chunk[i] = (back <= ring_pos) ? ring4096[(ring_pos - back) & 4095u] : 0.0f;
        }
        gtcrn_run_frame(g, chunk, g->out48_buf);
    }
    g->in48_fill = 0;
    g->out48_pos = 256;
    g->out48_ready = 1;
    g->active = 1;
    g->dirty_state = 1;
}

/* Non-blocking async prime for live pipelined mode (zero ONNX inference on RT audio thread!).
 * Returns 1 when primed and ready to crossfade into GTCRN, 0 while worker is priming (~0.6 ms). */
static int gtcrn_prime_async_poll(GtcrnDenoiser *g, const float *ring4096, uint64_t ring_pos) {
    if (!__atomic_load_n(&g->available, __ATOMIC_ACQUIRE) || !ring4096 || ring_pos == 0u) return 0;
    if (!g->use_pipe || !__atomic_load_n(&g->work_started, __ATOMIC_ACQUIRE)) {
        gtcrn_prime(g, ring4096, ring_pos);
        return 1;
    }
    if (!g->prime_pending) {
        if (g->prime_backoff_blocks > 0) {
            g->prime_backoff_blocks--;
            return 0;
        }
        /* Never overwrite worker input buffers while a previous hop is still in flight (rapid OFF->ON race guard). */
        if (__atomic_load_n(&g->done_seq, __ATOMIC_ACQUIRE) !=
            __atomic_load_n(&g->job_seq, __ATOMIC_RELAXED)) {
            return 0;
        }
        memcpy(g->prime_ring, ring4096, sizeof(g->prime_ring));
        g->prime_ring_pos = ring_pos;
        g->job_is_prime = 1;
        uint32_t seq = __atomic_load_n(&g->job_seq, __ATOMIC_RELAXED) + 1u;
        if (seq == 0u) seq = 1u;
        g->expected_seq = seq;
        __atomic_store_n(&g->job_seq, seq, __ATOMIC_RELEASE);
        gtcrn_wake_worker(g);
        g->prime_pending = 1;
        g->dirty_state = 1; /* ensures toggling GTCRN off mid-prime resets prime_pending cleanly */
        return 0;
    }
    uint32_t dseq = __atomic_load_n(&g->done_seq, __ATOMIC_ACQUIRE);
    if (dseq != g->expected_seq) {
        return 0; /* worker still priming; keep playing outgoing Bark/dry smoothly */
    }
    /* Exact 1-block-pipelined alignment (covers delta = 0, 256, or 512 samples = up to 10.67 ms):
     * Worker primed frames [-3, -2, -1] ending at p0 = g->prime_ring_pos, leaving done_out[0..767]
     * covering [p0 - 1560 .. p0 - 793], which matches current block start [p0+delta-1560..p0+delta-1305]
     * directly at out48_pos = delta for ALL delta in {0, 256, 512}! */
    uint64_t p0 = g->prime_ring_pos;
    if (ring_pos < p0 || (ring_pos - p0) > 512u) {
        g->prime_pending = 0;
        if (++g->prime_retries >= 4) {
            g->prime_retries = 0;
            g->prime_backoff_blocks = 48; /* ~256 ms backoff under heavy CPU load prevents livelock */
            return 0;
        }
        return gtcrn_prime_async_poll(g, ring4096, ring_pos);
    }
    uint32_t delta = (uint32_t)(ring_pos - p0); /* 0, 256, or 512 */
    memcpy(g->rt_dry_ring, ring4096, sizeof(g->rt_dry_ring));
    g->rt_dry_pos = ring_pos;
    for (uint32_t i = 0; i < delta; i++) {
        g->in48_buf[i] = ring4096[(p0 + (uint64_t)i) & 4095u];
    }
    /* Exact 1-block-pipelined alignment (GT_LAT_PIPE = 1560): done_out[0..767] covers [p0-1560..p0-793],
     * matching [p0+delta-1560 .. p0+delta-1305] at out48_pos = delta for ALL delta in {0, 256, 512}! */
    memcpy(g->out48_buf, g->done_out, sizeof(g->out48_buf));
    g->in48_fill = (int)delta;
    g->out48_pos = (int)delta;
    g->harvest_pending = 0;
    g->out48_ready = 1;
    g->miss_fade = 1.0;
    g->skip_warmup_hops = 0;
    g->prime_pending = 0;
    g->prime_retries = 0;
    g->prime_backoff_blocks = 0;
    g->expected_seq = dseq;
    {
        uint32_t ab = __atomic_load_n(&g->done_att_bits, __ATOMIC_ACQUIRE);
        float att_f = 0.0f;
        memcpy(&att_f, &ab, sizeof(att_f));
        g->last_att_db = (double)att_f;
    }
    g->active = 1;
    g->dirty_state = 1;
    return 1;
}

/* Process one 256-sample block in place.
 * Exact latency = GT_LAT (1304 samples = 27.17 ms) in sync mode, or GT_LAT_PIPE (1560 = 32.50 ms) in pipelined mode.
 * Dry/wet strength blends GTCRN output with exact time-aligned raw input! */
static void gtcrn_process(GtcrnDenoiser *g, float *buf, int n, double strength) {
    if (!__atomic_load_n(&g->available, __ATOMIC_ACQUIRE) || n != 256) return;
    if (strength <= 0.001) {
        if (g->active || g->dirty_state) gtcrn_reset(g);
        return;
    }
    if (strength > 1.0) strength = 1.0;
    g->active = 1;
    g->dirty_state = 1;

    const int piped = (g->use_pipe && __atomic_load_n(&g->work_started, __ATOMIC_ACQUIRE));

    /* 1-block (+5.33 ms) piped harvest BEFORE playing this block (16x headroom over 0.32 ms GTCRN!) */
    if (piped && g->harvest_pending) {
        g->harvest_pending = 0;
        uint32_t dseq = __atomic_load_n(&g->done_seq, __ATOMIC_ACQUIRE);
        if (g->expected_seq != 0u && dseq == g->expected_seq) {
            memcpy(g->out48_buf, g->done_out, sizeof(g->out48_buf));
            uint32_t ab = __atomic_load_n(&g->done_att_bits, __ATOMIC_ACQUIRE);
            float att_f = 0.0f;
            memcpy(&att_f, &ab, sizeof(att_f));
            g->last_att_db = (double)att_f;
            if (g->skip_warmup_hops > 0) {
                g->skip_warmup_hops--;
                g->out48_ready = 0;
            } else {
                g->out48_ready = 1;
            }
        } else {
            int was_missed = (g->expected_seq != 0u);
            g->out48_ready = 0;
            g->expected_seq = 0u;
            if (was_missed) g->skip_warmup_hops = 1;
        }
        g->out48_pos = 0;
    }

    /* Copy incoming 256 samples into 3-block accumulation buffer (+ RT dry ring if piped) */
    memcpy(g->in48_buf + g->in48_fill, buf, sizeof(float) * 256);
    g->in48_fill += 256;
    if (piped) {
        for (int i = 0; i < 256; i++) {
            g->rt_dry_ring[g->rt_dry_pos & 4095u] = isfinite(buf[i]) ? buf[i] : 0.0f;
            g->rt_dry_pos++;
        }
    }

    if (piped) {
        double mf_tgt = g->out48_ready ? 1.0 : 0.0;
        for (int i = 0; i < 256; i++) {
            uint64_t sample_pos = g->rt_dry_pos - 256u + (uint64_t)i;
            float raw_al = (sample_pos >= (uint64_t)GT_LAT_PIPE)
                               ? g->rt_dry_ring[(sample_pos - (uint64_t)GT_LAT_PIPE) & 4095u]
                               : 0.0f;
            float enh = (g->out48_ready && g->out48_pos + i < GT_HOP48) ? g->out48_buf[g->out48_pos + i] : raw_al;
            g->miss_fade += 0.03 * (mf_tgt - g->miss_fade);
            double e_blend = g->miss_fade * (double)enh + (1.0 - g->miss_fade) * (double)raw_al;
            buf[i] = (float)(strength * e_blend + (1.0 - strength) * (double)raw_al);
        }
        g->out48_pos += 256;
        if (g->out48_pos >= GT_HOP48) g->out48_pos = 0;

        /* Submit full 768-sample hop at end of Block 2 -> harvested 1 block (5.33 ms) later! */
        if (g->in48_fill >= GT_HOP48) {
            uint32_t dseq = __atomic_load_n(&g->done_seq, __ATOMIC_ACQUIRE);
            if (dseq == __atomic_load_n(&g->job_seq, __ATOMIC_RELAXED)) {
                memcpy(g->job_in, g->in48_buf, sizeof(g->job_in));
                g->job_is_prime = 0;
                uint32_t seq = __atomic_load_n(&g->job_seq, __ATOMIC_RELAXED) + 1u;
                if (seq == 0u) seq = 1u;
                g->expected_seq = seq;
                __atomic_store_n(&g->job_seq, seq, __ATOMIC_RELEASE);
                gtcrn_wake_worker(g);
            } else {
                g->expected_seq = 0u;
            }
            g->harvest_pending = 1;
            g->in48_fill = 0;
        }
    } else {
        if (g->in48_fill >= GT_HOP48) {
            gtcrn_run_frame(g, g->in48_buf, g->out48_buf);
            g->last_att_db = g->worker_att_db;
            g->out48_ready = 1;
            g->in48_fill = 0;
            g->out48_pos = 0;
        }
        if (g->out48_ready) {
            /* Blend enhanced audio with exact delay-aligned raw input for smooth strength control */
            for (int i = 0; i < 256; i++) {
                float enh = g->out48_buf[g->out48_pos + i];
                /* Raw sample delayed by GT_LAT relative to current block end */
                unsigned ridx = (g->raw_pos - (unsigned)(GT_HOP48 + GT_FIR_HALF) -
                                 (unsigned)(GT_HOP48 - g->out48_pos) + (unsigned)i) &
                                4095u;
                float raw_al = g->raw_delay[ridx];
                buf[i] = (float)(strength * (double)enh + (1.0 - strength) * (double)raw_al);
            }
            g->out48_pos += 256;
            if (g->out48_pos >= GT_HOP48) g->out48_pos = 0;
        } else {
            memset(buf, 0, sizeof(float) * 256);
        }
    }
}

#endif /* N3K0_GTCRN_DENOISE_H */
