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

#define GT_N 512
#define GT_HOP16 256
#define GT_HOP48 (GT_HOP16 * 3) /* 768 samples @ 48 kHz = 3 * BLOCK_SIZE */
#define GT_NB (GT_N / 2 + 1)    /* 257 */
#define GT_FIR_TAPS 25          /* symmetric linear-phase 3x LPF (delay = 12 samples @ 48 kHz) */
#define GT_FIR_HALF 12
/* Exact latency: 2*256 (3-block frame fill) + 768 (16ms STFT OLA) + 24 (dec+int FIR) = 1304 */
#define GT_LAT 1304
#define GT_CONV_LEN (2 * 1 * 16 * 16 * 33) /* 16896 */
#define GT_TRA_LEN (2 * 3 * 1 * 1 * 16)    /* 96 */
#define GT_INTER_LEN (2 * 1 * 33 * 16)     /* 1056 */

typedef struct {
    int available;
    int init_tried;
    int active;
    int dirty_state;
    pthread_t load_th;
    int load_started;
    int loading;
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtSessionOptions *opts;
    OrtSession *sess;
    OrtMemoryInfo *mem_info;

    N3k0RFFT rfft;
    double win[GT_N];
    float fir[GT_FIR_TAPS];

    /* 48 kHz -> 16 kHz decimator & full-band delay for HF residual preservation */
    float dec_hist[GT_FIR_TAPS];
    float int_hist[GT_FIR_TAPS];
    float in48_buf[GT_HOP48];
    int in48_fill;
    float out48_buf[GT_HOP48];
    int out48_pos;
    int out48_ready;

    /* Delayed raw 48 kHz ring matching GT_LAT for dry/wet blend + HF preservation */
    float raw_delay[2048];
    unsigned raw_pos;
    float lp_delay[2048];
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
    double last_att_db;
} GtcrnDenoiser;

static void gtcrn_reset(GtcrnDenoiser *g) {
    memset(g->dec_hist, 0, sizeof(g->dec_hist));
    memset(g->int_hist, 0, sizeof(g->int_hist));
    memset(g->in48_buf, 0, sizeof(g->in48_buf));
    memset(g->out48_buf, 0, sizeof(g->out48_buf));
    memset(g->raw_delay, 0, sizeof(g->raw_delay));
    memset(g->lp_delay, 0, sizeof(g->lp_delay));
    memset(g->stft_hist, 0, sizeof(g->stft_hist));
    memset(g->stft_ola, 0, sizeof(g->stft_ola));
    memset(g->conv_cache, 0, sizeof(g->conv_cache));
    memset(g->tra_cache, 0, sizeof(g->tra_cache));
    memset(g->inter_cache, 0, sizeof(g->inter_cache));
    g->in48_fill = 0;
    g->out48_pos = 0;
    g->out48_ready = 0;
    g->raw_pos = 0;
    g->lp_pos = 0;
    g->hf_gain_sm = 1.0;
    g->last_att_db = 0.0;
    g->active = 0;
    g->dirty_state = 0;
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
        fprintf(stderr, "WARN GTCRN warmup/shape validation failed; falling back to Bark DSP\n");
        fflush(stderr);
        g->api->ReleaseSession(g->sess);
        g->api->ReleaseSessionOptions(g->opts);
        g->sess = NULL;
        g->opts = NULL;
        n3k0_ort_release();
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
        return -1;
    }
    gtcrn_reset(g);
    __atomic_store_n(&g->available, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
    fprintf(stderr, "INFO Neural Denoiser ready (GTCRN, 16ms hop, 48kHz HF-preserving)\n");
    fflush(stderr);
    return 0;
}

static int gtcrn_init(GtcrnDenoiser *g) {
    memset(g, 0, sizeof(*g));
    return gtcrn_load_session(g);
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
static void gtcrn_start_load_async(GtcrnDenoiser *g) {
    if (__atomic_load_n(&g->init_tried, __ATOMIC_ACQUIRE)) return;
    if (__atomic_exchange_n(&g->loading, 1, __ATOMIC_ACQ_REL) != 0) return;
    if (pthread_create(&g->load_th, NULL, gtcrn_loader_thread, g) == 0) {
        g->load_started = 1;
    } else {
        __atomic_store_n(&g->loading, 0, __ATOMIC_RELEASE);
        __atomic_store_n(&g->init_tried, 1, __ATOMIC_RELEASE);
    }
}

static void gtcrn_free(GtcrnDenoiser *g) {
    if (g->load_started) {
        pthread_join(g->load_th, NULL);
        g->load_started = 0;
    }
    int avail = __atomic_load_n(&g->available, __ATOMIC_ACQUIRE);
    if (!avail && !g->sess && !g->opts) return;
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

static void gtcrn_run_frame(GtcrnDenoiser *g, const float *in48, float *out48) {
    /* 1) 48 kHz -> 16 kHz linear-phase FIR decimation (768 -> 256 samples)
     *    Also save delayed raw and LP-filtered 48 kHz samples so HF residual (x - lp)
     *    can be cleanly recombined after GTCRN enhances 0..8 kHz. */
    double in16[GT_HOP16];
    for (int i = 0; i < GT_HOP48; i++) {
        float x = isfinite(in48[i]) ? in48[i] : 0.0f;
        memmove(g->dec_hist, g->dec_hist + 1, sizeof(float) * (GT_FIR_TAPS - 1));
        g->dec_hist[GT_FIR_TAPS - 1] = x;
        float lp = 0.0f;
        for (int k = 0; k < GT_FIR_TAPS; k++) lp += g->fir[k] * g->dec_hist[k];
        /* dec_hist[GT_FIR_HALF] is in48 aligned with lp (exact 12-sample FIR delay) */
        g->raw_delay[g->raw_pos & 2047] = g->dec_hist[GT_FIR_HALF];
        g->lp_delay[g->lp_pos & 2047] = lp;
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
    if (ok && outs[0] && outs[1] && outs[2] && outs[3]) {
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
    g->last_att_db = 20.0 * log10(g->hf_gain_sm + 1e-6);

    /* 5) 16 kHz -> 48 kHz 3x symmetric zero-stuffed polyphase FIR interpolation + HF residual */
    /* Aligned delay of (raw - lp) relative to current g->raw_pos is GT_HOP48 (STFT OLA) + GT_FIR_HALF (interp FIR)
     * plus GT_HOP48 since raw_pos just advanced by GT_HOP48 for the current chunk -> offset = 2*GT_HOP48 + GT_FIR_HALF - i */
    for (int i = 0; i < GT_HOP48; i++) {
        float z = ((i % 3) == 0) ? (float)(3.0 * out16[i / 3]) : 0.0f;
        memmove(g->int_hist, g->int_hist + 1, sizeof(float) * (GT_FIR_TAPS - 1));
        g->int_hist[GT_FIR_TAPS - 1] = z;
        float lo48 = 0.0f;
        for (int k = 0; k < GT_FIR_TAPS; k++) lo48 += g->fir[k] * g->int_hist[k];

        unsigned idx = (g->raw_pos - (unsigned)(2 * GT_HOP48 - i) - (unsigned)GT_FIR_HALF) & 2047;
        float hf48 = g->raw_delay[idx] - g->lp_delay[idx];
        out48[i] = lo48 + (float)(g->hf_gain_sm * (double)hf48);
    }
}

/* Pre-prime GTCRN from the most recent 2*GT_HOP48 + GT_FIR_TAPS samples in a 2048-sample ring
 * so mid-stream toggles and async load completions start at full COLA with zero silence gap! */
static void gtcrn_prime(GtcrnDenoiser *g, const float *ring2048, uint64_t ring_pos) {
    if (!__atomic_load_n(&g->available, __ATOMIC_ACQUIRE) || !ring2048 || ring_pos == 0u) return;
    gtcrn_reset(g);
    const uint64_t hist_need = (uint64_t)(2 * GT_HOP48);
    /* Fill dec_hist with the GT_FIR_TAPS samples immediately preceding frame 1 so FIR has zero edge transient */
    for (int k = 0; k < GT_FIR_TAPS; k++) {
        uint64_t back = hist_need + (uint64_t)(GT_FIR_TAPS - k);
        g->dec_hist[k] = (back <= ring_pos) ? ring2048[(ring_pos - back) & 2047u] : 0.0f;
    }
    float chunk[GT_HOP48];
    for (int f = 0; f < 2; f++) {
        uint64_t start_back = (uint64_t)((2 - f) * GT_HOP48);
        for (int i = 0; i < GT_HOP48; i++) {
            uint64_t back = start_back - (uint64_t)i;
            chunk[i] = (back <= ring_pos) ? ring2048[(ring_pos - back) & 2047u] : 0.0f;
        }
        gtcrn_run_frame(g, chunk, g->out48_buf);
    }
    /* out48_buf[256..767] now covers [t - GT_LAT .. t - GT_LAT + 511] at exact GT_LAT alignment */
    g->in48_fill = 0;
    g->out48_pos = 256;
    g->out48_ready = 1;
    g->active = 1;
    g->dirty_state = 1;
}

/* Process one 256-sample block in place. Exact latency = GT_LAT (1304 samples = 27.17 ms).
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

    /* Copy incoming 256 samples into 3-block accumulation buffer */
    memcpy(g->in48_buf + g->in48_fill, buf, sizeof(float) * 256);
    g->in48_fill += 256;

    if (g->in48_fill >= GT_HOP48) {
        gtcrn_run_frame(g, g->in48_buf, g->out48_buf);
        g->in48_fill = 0;
        g->out48_pos = 0;
        g->out48_ready = 1;
    }

    if (g->out48_ready) {
        /* Blend enhanced audio with exact delay-aligned raw input for smooth strength control */
        for (int i = 0; i < 256; i++) {
            float enh = g->out48_buf[g->out48_pos + i];
            /* Raw sample delayed by GT_LAT relative to current block end */
            unsigned ridx = (g->raw_pos - (unsigned)(GT_HOP48 + GT_FIR_HALF) - (unsigned)(GT_HOP48 - g->out48_pos) +
                             (unsigned)i) &
                            2047;
            float raw_al = g->raw_delay[ridx];
            buf[i] = (float)(strength * (double)enh + (1.0 - strength) * (double)raw_al);
        }
        g->out48_pos += 256;
        if (g->out48_pos >= GT_HOP48) g->out48_pos = 0;
    } else {
        memset(buf, 0, sizeof(float) * 256);
    }
}

#endif /* N3K0_GTCRN_DENOISE_H */
