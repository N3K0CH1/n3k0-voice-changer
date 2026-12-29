/* ------------------------------------------------------------------ */
/* PC-NSF-HiFiGAN 44.1 kHz Neural Source-Filter Engine (Pure C + ORT) */
/* Eliminates TD-PSOLA metallic buzz completely while keeping the      */
/* user's own voice (zero reference clip needed, ~70-105 ms latency,  */
/* RTF ~0.20 on pure CPU!).                                            */
/*                                                                     */
/* Pipeline:                                                           */
/*   - Rational 16-tap Blackman-sinc 48 kHz -> 44.1 kHz resampler     */
/*   - Exact OpenVPI 2048-pt STFT (hop 512 = 11.61 ms, Hann)          */
/*   - Voiced-only non-uniform Fant STFT magnitude warp + LF tilt     */
/*   - 128-bin Slaney Mel filterbank (40..16000 Hz, log clamp 1e-5)   */
/*   - Bundled SwiftF0 neural pitch (16 kHz, center=True, uv=0.0)      */
/*   - True-Envelope + target-F0 harmonic-comb Mel transfer (<2.2 kHz) */
/*   - Streaming PC-NSF-HiFiGAN 44.1 kHz ONNX (L=8, R=2 + edge pad)    */
/*   - Spring-centered SOLA (9.1 ms fade, +/-5.9 ms search)            */
/*   - Rational 16-tap Blackman-sinc 44.1 kHz -> 48 kHz resampler      */
/* ------------------------------------------------------------------ */
#ifndef N3K0_PCNSF_ENGINE_H
#define N3K0_PCNSF_ENGINE_H

#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <sys/resource.h>
#include <unistd.h>
#endif

#include "dsp_math.h"
#include "n3k0_log.h"
#include "n3k0_params.h"
#include "n3k0_wake.h"
#include "ort_shared.h"

#define PCNSF_SR_EXT 48000
#define PCNSF_SR_INT 44100
#define PCNSF_SR_F0  16000
#define PCNSF_NFFT   2048
#define PCNSF_NBINS  (PCNSF_NFFT / 2 + 1) /* 1025 */
#define PCNSF_HOP    512                  /* 11.61 ms @ 44.1 kHz */
#define PCNSF_MELS   128
#define PCNSF_LEFT_F 8                    /* 93 ms left context + 2-frame replicated edge pad */
#define PCNSF_RIGHT_F 2                   /* 23.2 ms right lookahead + 2-frame replicated edge pad */
#define PCNSF_EDGE_PAD 2                  /* zero-latency replicated Mel/F0 padding prevents conv_pre 0.0 edge impulse */
#define PCNSF_MAX_CHUNK_F 6               /* 4 (46.4ms LL) or 6 (69.7ms std) */
#define PCNSF_MAX_WIN_F (PCNSF_LEFT_F + PCNSF_MAX_CHUNK_F + PCNSF_RIGHT_F) /* 16 frames */
#define PCNSF_MAX_WIN44 ((PCNSF_MAX_WIN_F - 1) * PCNSF_HOP + PCNSF_NFFT)   /* 9728 samples */
#define PCNSF_MAX_OUT44 (PCNSF_MAX_CHUNK_F * PCNSF_HOP)                     /* 3072 samples */
#define PCNSF_MAX_OUT48 4096
#define PCNSF_SOLA_LEN  400               /* 9.1 ms @ 44.1 kHz */
#define PCNSF_SOLA_HALF 260               /* +/- 5.9 ms @ 44.1 kHz (full period down to 85 Hz) */
#define PCNSF_OUT_CAP   32768
#define PCNSF_OUT_MASK  (PCNSF_OUT_CAP - 1)
#define PCNSF_SINC_TAPS 16
#define PCNSF_SINC_HALF 7
#define PCNSF_SINC_PH   256

static inline double pcnsf_smoothstep(double lo, double hi, double x) {
    double t = clampd((x - lo) / (hi - lo), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

typedef struct {
    int enable;
    int voice_mode;   /* 0 = Fem, 1 = Masc */
    double shift_st;  /* target shift in semitones */
    double formant;   /* target formant ratio (e.g. 1.18 Fem / 0.82 Masc) */
    double target_hz; /* target median Hz for intonation pivot */
    double speaker_f0;/* detected speaker median Hz (0 = unknown -> fallback target_hz) */
    double intonation;/* 0.6..1.6 intonation multiplier */
    double light;     /* 0..1 vocal weight tilt */
    int low_latency;  /* 1 = 4-frame (46.4ms), 0 = 6-frame (69.7ms) */
    double silence_thr;
    int dsp_preroll_hold;
} PcNsfCtl;

typedef struct {
    /* Shared ORT handles */
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtMemoryInfo *mem;
    int ort_held;

    /* Sessions */
    OrtSessionOptions *opts_voc;
    OrtSession *sess_voc;
    OrtSessionOptions *opts_swift;
    OrtSession *sess_swift;
    int swift_out_f64;

    /* Precomputed DSP tables */
    N3k0RFFT rfft; /* 2048-pt */
    double hann[PCNSF_NFFT];
    float mel_fb[PCNSF_MELS][PCNSF_NBINS];
    int mel_k0[PCNSF_MELS];
    int mel_k1[PCNSF_MELS];
    float sinc_tbl[PCNSF_SINC_PH + 1][PCNSF_SINC_TAPS];
    float f0_dec_tbl[65][13]; /* 64-phase 13-tap Blackman-sinc 44.1 -> 16 kHz AA decimation */

    /* Cached voiced Fant warp & tilt tables (worker-owned) */
    float cached_src_bin[PCNSF_NBINS];
    float cached_tilt_lin[PCNSF_NBINS];
    int cache_valid;
    int cache_vmode;
    double cache_fm;
    double cache_light;

    /* Audio-thread 48 -> 44.1 kHz streaming resampler (doubled 32-float ring: zero memmove) */
    float dn_hist[PCNSF_SINC_TAPS * 2];
    int dn_pos;
    double dn_phase;
    float in44_ring[PCNSF_MAX_WIN44];
    int in44_fill;
    /* Rolling Viterbi F0 fallback aligned to 44.1 kHz frames */
    float f0_hist[PCNSF_MAX_WIN_F];
    int f0_sub44;
    float f0_acc;
    int f0_cnt;

    /* Worker-thread 44.1 -> 48 kHz continuous resampler + SOLA state */
    float up_hist[PCNSF_SINC_TAPS * 2];
    int up_pos;
    double up_phase;
    float sola_tail[PCNSF_SOLA_LEN];
    int have_sola;
    int warned_run;

    /* Audio-thread output ring & smooth crossfade */
    float out_ring[PCNSF_OUT_CAP];
    unsigned out_rpos;
    unsigned out_count;
    int active_chunk_f;
    int pending_chunk_f;
    int primed;
    int prime_started;
    int prime_wait48;
    double mix;
    double underrun_env;
    float last_y;
    int latency_samples;

    /* Wait-free SPSC worker + async loader */
    pthread_mutex_t state_lock;
    int ready;         /* atomic */
    int failed;        /* atomic */
    int loading;       /* atomic */
    int ep_active_pub; /* atomic */
    int last_ms_x10;   /* atomic */
    uint32_t load_gen; /* atomic */
    uint32_t seen_load_gen;
    int use_async;

    pthread_t ctrl_th;
    pthread_mutex_t ctrl_lock;
    pthread_cond_t ctrl_cv;
    int ctrl_started;
    int ctrl_stop;
    int ctrl_cmd;
    uint32_t ctrl_gen; /* atomic */
    char req_path[1024];
    int req_ep;
    int req_low_lat;

    pthread_t work_th;
    int work_started; /* atomic */
    int work_stop;    /* atomic */
    N3k0Wake work_wake;
    uint32_t job_seq;          /* atomic */
    uint32_t job_consumed_seq; /* atomic */
    uint32_t reset_gen;        /* atomic */
    uint32_t worker_gen;

    float job_win44[PCNSF_MAX_WIN44];
    float job_vf0[PCNSF_MAX_WIN_F];
    int job_chunk_f;
    uint32_t job_gen;
    PcNsfCtl job_ctl;

    float done_out48[2][PCNSF_MAX_OUT48];
    int done_n48[2];
    uint32_t done_gen[2];
    uint32_t done_r; /* atomic */
    uint32_t done_w; /* atomic */

    float sync_out48[PCNSF_MAX_OUT48];
} PcNsfEngine;

static double pcnsf_now_ms(void) {
#ifdef _WIN32
    static int64_t freq_q = 0;
    int64_t f = __atomic_load_n(&freq_q, __ATOMIC_RELAXED);
    if (f == 0) {
        LARGE_INTEGER freq;
        if (QueryPerformanceFrequency(&freq) && freq.QuadPart > 0) {
            f = (int64_t)freq.QuadPart;
            __atomic_store_n(&freq_q, f, __ATOMIC_RELAXED);
        } else return 0.0;
    }
    LARGE_INTEGER now;
    QueryPerformanceCounter(&now);
    return (double)now.QuadPart * 1000.0 / (double)f;
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec * 1e-6;
#endif
}

static inline void pcnsf_consume_st(const OrtApi *api, OrtStatus *st) {
    if (st && api) api->ReleaseStatus(st);
}

/* Exact Slaney Hz <-> Mel conversion matching librosa.filters.mel(..., htk=False, norm='slaney') */
static double pcnsf_hz_to_mel_slaney(double hz) {
    const double f_sp = 200.0 / 3.0;
    const double min_log_hz = 1000.0;
    const double min_log_mel = min_log_hz / f_sp;
    const double logstep = log(6.4) / 27.0;
    if (hz >= min_log_hz) return min_log_mel + log(hz / min_log_hz) / logstep;
    return hz / f_sp;
}

static double pcnsf_mel_to_hz_slaney(double mel) {
    const double f_sp = 200.0 / 3.0;
    const double min_log_hz = 1000.0;
    const double min_log_mel = min_log_hz / f_sp;
    const double logstep = log(6.4) / 27.0;
    if (mel >= min_log_mel) return min_log_hz * exp(logstep * (mel - min_log_mel));
    return mel * f_sp;
}

static void pcnsf_init_tables(PcNsfEngine *p) {
    n3k0_rfft_init(&p->rfft, PCNSF_NFFT);
    /* Periodic Hann window matching librosa/torch.hann_window(2048, periodic=True) */
    for (int n = 0; n < PCNSF_NFFT; n++) {
        p->hann[n] = 0.5 - 0.5 * cos(2.0 * M_PI * (double)n / (double)PCNSF_NFFT);
    }

    /* Exact 128-bin Slaney Mel filterbank (40..16000 Hz, sr=44100, n_fft=2048) */
    double m_lo = pcnsf_hz_to_mel_slaney(40.0);
    double m_hi = pcnsf_hz_to_mel_slaney(16000.0);
    double m_pts[PCNSF_MELS + 2];
    for (int i = 0; i < PCNSF_MELS + 2; i++) {
        double m = m_lo + (m_hi - m_lo) * (double)i / (double)(PCNSF_MELS + 1);
        m_pts[i] = pcnsf_mel_to_hz_slaney(m);
    }
    memset(p->mel_fb, 0, sizeof(p->mel_fb));
    for (int b = 0; b < PCNSF_MELS; b++) {
        double f0 = m_pts[b], f1 = m_pts[b + 1], f2 = m_pts[b + 2];
        double enorm = 2.0 / (f2 - f0);
        int k0 = PCNSF_NBINS, k1 = 0;
        for (int k = 0; k < PCNSF_NBINS; k++) {
            double fk = (double)k * (double)PCNSF_SR_INT / (double)PCNSF_NFFT;
            double w = 0.0;
            if (fk > f0 && fk < f2) {
                double wl = (fk - f0) / (f1 - f0);
                double wr = (f2 - fk) / (f2 - f1);
                w = (wl < wr ? wl : wr) * enorm;
                if (w < 0.0) w = 0.0;
            }
            p->mel_fb[b][k] = (float)w;
            if (w > 0.0) {
                if (k < k0) k0 = k;
                if (k + 1 > k1) k1 = k + 1;
            }
        }
        p->mel_k0[b] = (k0 < k1) ? k0 : 0;
        p->mel_k1[b] = (k0 < k1) ? k1 : 0;
    }

    /* 256-phase 16-tap Blackman-sinc resampler kernel table */
    for (int ph = 0; ph <= PCNSF_SINC_PH; ph++) {
        double frac = (double)ph / (double)PCNSF_SINC_PH;
        double sum = 0.0;
        for (int k = 0; k < PCNSF_SINC_TAPS; k++) {
            double x = (double)k - (double)PCNSF_SINC_HALF - frac;
            /* Mild 0.92 cutoff prevents aliasing on 48->44.1 kHz downsampling */
            double sc = fabs(x) < 1e-8 ? 0.92 : sin(M_PI * 0.92 * x) / (M_PI * x);
            double u = 0.5 + x / (double)PCNSF_SINC_TAPS;
            double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                              : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
            p->sinc_tbl[ph][k] = (float)(sc * w);
            sum += sc * w;
        }
        if (fabs(sum) > 1e-9) {
            for (int k = 0; k < PCNSF_SINC_TAPS; k++) p->sinc_tbl[ph][k] = (float)(p->sinc_tbl[ph][k] / sum);
        }
    }

    /* 64-phase 13-tap Blackman-sinc anti-aliasing decimation table (44.1 -> 16 kHz, fc = 0.326) */
    const double f0_fc = 0.90 * (double)PCNSF_SR_F0 / (double)PCNSF_SR_INT;
    for (int ph = 0; ph <= 64; ph++) {
        double frac = (double)ph / 64.0;
        double sum = 0.0;
        for (int k = 0; k < 13; k++) {
            double x = (double)(k - 6) - frac;
            double sc = fabs(x) < 1e-8 ? f0_fc : sin(M_PI * f0_fc * x) / (M_PI * x);
            double u = 0.5 + x / 13.0;
            double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                              : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
            p->f0_dec_tbl[ph][k] = (float)(sc * w);
            sum += sc * w;
        }
        if (fabs(sum) > 1e-9) {
            for (int k = 0; k < 13; k++) p->f0_dec_tbl[ph][k] = (float)(p->f0_dec_tbl[ph][k] / sum);
        }
    }
}

static inline float pcnsf_sinc_eval(const PcNsfEngine *p, const float *hist, double frac) {
    if (frac < 0.0) frac = 0.0;
    if (frac > 1.0) frac = 1.0;
    double pf = frac * (double)PCNSF_SINC_PH;
    int i0 = (int)pf;
    if (i0 >= PCNSF_SINC_PH) i0 = PCNSF_SINC_PH - 1;
    float a = (float)(pf - (double)i0);
    const float *c0 = p->sinc_tbl[i0];
    const float *c1 = p->sinc_tbl[i0 + 1];
    float acc = 0.0f;
    for (int k = 0; k < PCNSF_SINC_TAPS; k++) {
        acc += (c0[k] + a * (c1[k] - c0[k])) * hist[k];
    }
    return acc;
}

static int pcnsf_async_prime_wait48(const PcNsfEngine *p, int chunk_f) {
    int ep = __atomic_load_n(&p->ep_active_pub, __ATOMIC_ACQUIRE);
    int chunk48 = (int)llround((double)(chunk_f * PCNSF_HOP) * (double)PCNSF_SR_EXT / (double)PCNSF_SR_INT);
    /* Decoupled async prime margin covers inference time (28 ms CPU / 14 ms GPU) instead of wasting a full chunk! */
    int w = (ep != N3K0_EP_ACTIVE_CPU) ? 672 : 1344;
    return (w < chunk48) ? w : chunk48;
}

static int pcnsf_calc_latency_samples(const PcNsfEngine *p, int chunk_f) {
    /* Exact 44.1 kHz latency:
     *  - chunk_f * 512 buffering until trigger
     *  - PCNSF_RIGHT_F * 512 right lookahead
     *  - (PCNSF_NFFT - PCNSF_HOP) / 2 = 768 STFT alignment margin
     *  - 15.35 samples combined 48->44.1 and 44.1->48 16-tap Blackman-sinc group delay
     *  (+ decoupled async prime margin in live worker mode) */
    double n44 = (double)(chunk_f * PCNSF_HOP + PCNSF_RIGHT_F * PCNSF_HOP + (PCNSF_NFFT - PCNSF_HOP) / 2) + 15.35;
    int lat48 = (int)llround(n44 * (double)PCNSF_SR_EXT / (double)PCNSF_SR_INT);
    if (p->use_async) lat48 += pcnsf_async_prime_wait48(p, chunk_f);
    return lat48;
}

static void pcnsf_try_load_swiftf0(PcNsfEngine *p) {
    if (!p->api || !p->env || !p->mem) return;
    char spath[1024];
    if (n3k0_find_asset("assets/models/swiftf0.onnx", spath, sizeof(spath)) != 0) return;
    OrtStatus *st = p->api->CreateSessionOptions(&p->opts_swift);
    if (st) { p->api->ReleaseStatus(st); return; }
    n3k0_ort_configure_options(p->api, p->lib, p->opts_swift, N3K0_EP_CPU, 1);
    st = n3k0_ort_create_session_utf8(p->api, p->env, spath, p->opts_swift, &p->sess_swift);
    if (st || !p->sess_swift) {
        if (st) p->api->ReleaseStatus(st);
        if (p->opts_swift) { p->api->ReleaseSessionOptions(p->opts_swift); p->opts_swift = NULL; }
        return;
    }
    /* Quick schema check for float32 vs float64 pitch output */
    float warm[1024] = {0};
    int64_t ash[2] = {1, 1024};
    float fmin_v = 55.0f, fmax_v = 600.0f;
    OrtValue *ins[3] = {NULL, NULL, NULL}, *outs[2] = {NULL, NULL};
    const char *in_nm[3] = {"audio", "fmin", "fmax"};
    const char *out_nm[2] = {"pitch", "confidence"};
    OrtStatus *ws = p->api->CreateTensorWithDataAsOrtValue(p->mem, warm, sizeof(warm), ash, 2,
                                                           ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[0]);
    if (!ws) ws = p->api->CreateTensorWithDataAsOrtValue(p->mem, &fmin_v, sizeof(float), NULL, 0,
                                                         ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[1]);
    if (!ws) ws = p->api->CreateTensorWithDataAsOrtValue(p->mem, &fmax_v, sizeof(float), NULL, 0,
                                                         ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[2]);
    if (!ws) ws = p->api->Run(p->sess_swift, NULL, in_nm, (const OrtValue *const *)ins, 3, out_nm, 2, outs);
    int ok = 0;
    if (!ws && outs[0] && outs[1]) {
        OrtTensorTypeAndShapeInfo *pi = NULL;
        ONNXTensorElementDataType pet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
        OrtStatus *ts = p->api->GetTensorTypeAndShape(outs[0], &pi);
        if (!ts && pi) {
            pcnsf_consume_st(p->api, p->api->GetTensorElementType(pi, &pet));
            p->api->ReleaseTensorTypeAndShapeInfo(pi);
        }
        pcnsf_consume_st(p->api, ts);
        if (pet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT || pet == ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE) {
            p->swift_out_f64 = (pet == ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE);
            ok = 1;
        }
    }
    pcnsf_consume_st(p->api, ws);
    for (int i = 0; i < 3; i++) if (ins[i]) p->api->ReleaseValue(ins[i]);
    for (int i = 0; i < 2; i++) if (outs[i]) p->api->ReleaseValue(outs[i]);
    if (!ok) {
        p->api->ReleaseSession(p->sess_swift); p->sess_swift = NULL;
        p->api->ReleaseSessionOptions(p->opts_swift); p->opts_swift = NULL;
    }
}

static void pcnsf_release_sessions(PcNsfEngine *p) {
    __atomic_store_n(&p->ready, 0, __ATOMIC_RELEASE);
    if (p->api) {
        if (p->sess_voc)   { p->api->ReleaseSession(p->sess_voc); p->sess_voc = NULL; }
        if (p->opts_voc)   { p->api->ReleaseSessionOptions(p->opts_voc); p->opts_voc = NULL; }
        if (p->sess_swift) { p->api->ReleaseSession(p->sess_swift); p->sess_swift = NULL; }
        if (p->opts_swift) { p->api->ReleaseSessionOptions(p->opts_swift); p->opts_swift = NULL; }
    }
}

static int pcnsf_load_sync_impl(PcNsfEngine *p, const char *model_path, int ep_pref, int low_latency,
                                int check_gen, uint32_t expected_gen) {
    pthread_mutex_lock(&p->state_lock);
    pcnsf_release_sessions(p);
    __atomic_store_n(&p->failed, 0, __ATOMIC_RELEASE);

    char resolved[1024] = {0};
    if (model_path && model_path[0]) {
        snprintf(resolved, sizeof(resolved), "%s", model_path);
    } else if (n3k0_find_asset("assets/models/pc_nsf_hifigan_44.1k_hop512_128bin_2025.02.onnx",
                               resolved, sizeof(resolved)) != 0) {
        resolved[0] = '\0';
    }
    if (!resolved[0] || !n3k0_file_exists_utf8(resolved)) {
        pthread_mutex_lock(&p->ctrl_lock);
        if (!check_gen || (__atomic_load_n(&p->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !p->ctrl_stop))
            __atomic_store_n(&p->failed, 1, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&p->ctrl_lock);
        pthread_mutex_unlock(&p->state_lock);
        return 0;
    }

    if (!p->ort_held) {
        if (!n3k0_ort_acquire(&p->api, &p->env, &p->mem, &p->lib)) {
            pthread_mutex_lock(&p->ctrl_lock);
            if (!check_gen || (__atomic_load_n(&p->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !p->ctrl_stop))
                __atomic_store_n(&p->failed, 1, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&p->ctrl_lock);
            pthread_mutex_unlock(&p->state_lock);
            return 0;
        }
        p->ort_held = 1;
    }

    OrtStatus *st = p->api->CreateSessionOptions(&p->opts_voc);
    if (st) goto fail;
    int ep_act = n3k0_ort_configure_options(p->api, p->lib, p->opts_voc, ep_pref, 4);
    st = n3k0_ort_create_session_utf8(p->api, p->env, resolved, p->opts_voc, &p->sess_voc);
    if (st && ep_act != N3K0_EP_ACTIVE_CPU) {
        p->api->ReleaseStatus(st); st = NULL;
        p->api->ReleaseSessionOptions(p->opts_voc); p->opts_voc = NULL;
        st = p->api->CreateSessionOptions(&p->opts_voc);
        if (!st) {
            ep_act = n3k0_ort_configure_options(p->api, p->lib, p->opts_voc, N3K0_EP_CPU, 4);
            st = n3k0_ort_create_session_utf8(p->api, p->env, resolved, p->opts_voc, &p->sess_voc);
        }
    }
    if (st || !p->sess_voc) goto fail;

    pcnsf_try_load_swiftf0(p);

    /* Warmup 16-frame inference to verify exact input/output contract;
     * if a GPU EP created the session but fails kernel execution during warmup,
     * retry once on CPU (matching rvc_engine.h). */
    for (int attempt = 0; attempt < 2; attempt++) {
        float wmel[16 * PCNSF_MELS];
        float wf0[16];
        for (int i = 0; i < 16 * PCNSF_MELS; i++) wmel[i] = -11.5f;
        for (int i = 0; i < 16; i++) wf0[i] = 0.0f;
        int64_t sh_m[3] = {1, 16, PCNSF_MELS};
        int64_t sh_f[2] = {1, 16};
        OrtValue *ins[2] = {NULL, NULL}, *out_v = NULL;
        const char *in_nm[2] = {"mel", "f0"};
        const char *out_nm[1] = {"waveform"};
        st = p->api->CreateTensorWithDataAsOrtValue(p->mem, wmel, sizeof(wmel), sh_m, 3,
                                                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[0]);
        if (!st) st = p->api->CreateTensorWithDataAsOrtValue(p->mem, wf0, sizeof(wf0), sh_f, 2,
                                                             ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[1]);
        if (!st) st = p->api->Run(p->sess_voc, NULL, in_nm, (const OrtValue *const *)ins, 2, out_nm, 1, &out_v);
        int warm_ok = (!st && out_v != NULL);
        if (ins[0]) p->api->ReleaseValue(ins[0]);
        if (ins[1]) p->api->ReleaseValue(ins[1]);
        if (out_v) p->api->ReleaseValue(out_v);
        if (warm_ok) break;
        if (attempt == 0 && ep_act != N3K0_EP_ACTIVE_CPU) {
            n3k0_logf(N3K0_LOG_WARN, "PC-NSF-HiFiGAN warmup failed on %s (%s); falling back to CPU",
                      n3k0_ort_ep_name(ep_act), (st && p->api) ? p->api->GetErrorMessage(st) : "run error");
            pcnsf_consume_st(p->api, st); st = NULL;
            if (p->sess_voc) { p->api->ReleaseSession(p->sess_voc); p->sess_voc = NULL; }
            if (p->opts_voc) { p->api->ReleaseSessionOptions(p->opts_voc); p->opts_voc = NULL; }
            st = p->api->CreateSessionOptions(&p->opts_voc);
            if (!st) {
                ep_act = n3k0_ort_configure_options(p->api, p->lib, p->opts_voc, N3K0_EP_CPU, 4);
                st = n3k0_ort_create_session_utf8(p->api, p->env, resolved, p->opts_voc, &p->sess_voc);
            }
            if (st || !p->sess_voc) goto fail;
            continue;
        }
        goto fail;
    }

    p->have_sola = 0;
    memset(p->sola_tail, 0, sizeof(p->sola_tail));
    memset(p->up_hist, 0, sizeof(p->up_hist));
    p->up_pos = 0;
    p->up_phase = 0.0;
    p->warned_run = 0;
    __atomic_store_n(&p->ep_active_pub, ep_act, __ATOMIC_RELEASE);
    /* Only touch RT-owned active_chunk_f/pending_chunk_f on sync loads (!check_gen);
     * async live reloads adopt req_cf cleanly on RT when mix <= 1e-6 via load_gen! */
    int init_cf = low_latency ? 4 : 6;
    if (!check_gen) {
        p->active_chunk_f = init_cf;
        p->pending_chunk_f = 0;
    }
    __atomic_store_n(&p->latency_samples, pcnsf_calc_latency_samples(p, init_cf), __ATOMIC_RELEASE);

    pthread_mutex_lock(&p->ctrl_lock);
    if (check_gen && (__atomic_load_n(&p->ctrl_gen, __ATOMIC_ACQUIRE) != expected_gen || p->ctrl_stop)) {
        pthread_mutex_unlock(&p->ctrl_lock);
        pcnsf_release_sessions(p);
        pthread_mutex_unlock(&p->state_lock);
        return 0;
    }
    __atomic_add_fetch(&p->load_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&p->ready, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&p->failed, 0, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&p->ctrl_lock);
    n3k0_logf(N3K0_LOG_INFO, "PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural ready (ep=%s, f0=%s)",
              n3k0_ort_ep_name(ep_act), p->sess_swift ? "swiftf0" : "viterbi");
    pthread_mutex_unlock(&p->state_lock);
    return 1;

fail:
    n3k0_logf(N3K0_LOG_WARN, "PC-NSF-HiFiGAN load failed: %s",
              (st && p->api) ? p->api->GetErrorMessage(st) : "session error");
    pcnsf_consume_st(p->api, st);
    pcnsf_release_sessions(p);
    pthread_mutex_lock(&p->ctrl_lock);
    if (!check_gen || (__atomic_load_n(&p->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !p->ctrl_stop))
        __atomic_store_n(&p->failed, 1, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&p->ctrl_lock);
    pthread_mutex_unlock(&p->state_lock);
    return 0;
}

/* Extract accurate SwiftF0 pitch + continuous voicing probability aligned to 44.1 kHz STFT centers */
static void pcnsf_extract_f0(PcNsfEngine *p, const float *win44, int n44, const float *vf0_fallback,
                             int n_frames, float *out_f0, float *out_vprob) {
    if (!p->sess_swift) {
        for (int t = 0; t < n_frames; t++) {
            out_f0[t] = vf0_fallback[t];
            out_vprob[t] = (vf0_fallback[t] > 45.0f) ? 1.0f : 0.0f;
        }
        return;
    }
    /* Band-limited 13-tap Blackman-sinc downsample 44.1 -> 16 kHz with 256-sample mirror padding so
     * high-frequency sibilants never alias into SwiftF0 and edge frames keep full confidence! */
    int n16 = (int)((int64_t)n44 * (int64_t)PCNSF_SR_F0 / (int64_t)PCNSF_SR_INT);
    if (n16 < 512) {
        for (int t = 0; t < n_frames; t++) {
            out_f0[t] = vf0_fallback[t];
            out_vprob[t] = (vf0_fallback[t] > 45.0f) ? 1.0f : 0.0f;
        }
        return;
    }
    if (n16 > 4200) n16 = 4200;
    const int pad16 = 256;
    const int n16_pad = n16 + 2 * pad16;
    float wav16[4200 + 512];
    double step = (double)PCNSF_SR_INT / (double)PCNSF_SR_F0;
    for (int i = 0; i < n16; i++) {
        double pos = (double)i * step;
        int i0 = (int)floor(pos);
        double frac = pos - (double)i0;
        double pf = frac * 64.0;
        int p0 = (int)pf;
        if (p0 < 0) p0 = 0;
        if (p0 >= 64) p0 = 63;
        float a = (float)(pf - (double)p0);
        const float *c0 = p->f0_dec_tbl[p0];
        const float *c1 = p->f0_dec_tbl[p0 + 1];
        float acc = 0.0f;
        for (int k = 0; k < 13; k++) {
            int si = i0 + k - 6;
            if (si < 0) si = 0;
            else if (si >= n44) si = n44 - 1;
            acc += (c0[k] + a * (c1[k] - c0[k])) * win44[si];
        }
        wav16[pad16 + i] = acc;
    }
    for (int i = 0; i < pad16; i++) {
        int ri = pad16 - i;
        if (ri >= n16) ri = n16 - 1;
        wav16[i] = wav16[pad16 + ri];
        int ei = n16 - 2 - i;
        if (ei < 0) ei = 0;
        wav16[pad16 + n16 + i] = wav16[pad16 + ei];
    }

    int64_t ash[2] = {1, n16_pad};
    float fmin_v = 55.0f, fmax_v = 950.0f;
    OrtValue *ins[3] = {NULL, NULL, NULL}, *outs[2] = {NULL, NULL};
    const char *in_nm[3] = {"audio", "fmin", "fmax"};
    const char *out_nm[2] = {"pitch", "confidence"};
    OrtStatus *st = p->api->CreateTensorWithDataAsOrtValue(p->mem, wav16, (size_t)n16_pad * sizeof(float), ash, 2,
                                                           ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[0]);
    if (!st) st = p->api->CreateTensorWithDataAsOrtValue(p->mem, &fmin_v, sizeof(float), NULL, 0,
                                                         ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[1]);
    if (!st) st = p->api->CreateTensorWithDataAsOrtValue(p->mem, &fmax_v, sizeof(float), NULL, 0,
                                                         ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[2]);
    if (!st) st = p->api->Run(p->sess_swift, NULL, in_nm, (const OrtValue *const *)ins, 3, out_nm, 2, outs);

    int ok = 0;
    if (!st && outs[0] && outs[1]) {
        size_t n_sf = 0, n_cf = 0;
        ONNXTensorElementDataType p_et = p->swift_out_f64 ? ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE
                                                          : ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT;
        void *pd = NULL;
        float *cd = NULL;
        int sf_chk = n3k0_ort_check_tensor(p->api, outs[0], p_et, 2u, &n_sf) &&
                     n3k0_ort_check_tensor(p->api, outs[1], ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, n_sf, &n_cf);
        OrtStatus *s1 = sf_chk ? p->api->GetTensorMutableData(outs[0], &pd) : NULL;
        OrtStatus *s2 = (sf_chk && !s1) ? p->api->GetTensorMutableData(outs[1], (void **)&cd) : NULL;
        if (sf_chk && !s1 && !s2 && pd && cd) {
            /* SwiftF0 frame j is centered at sample (256 * j) in wav16 (center=True, offset by +pad16 = 256).
             * STFT frame t covers win44[t*512 .. t*512 + 2048), centered at sample (t*512 + 1024) @ 44.1 kHz. */
            for (int t = 0; t < n_frames; t++) {
                double t_sec = ((double)t * (double)PCNSF_HOP + (double)(PCNSF_NFFT / 2)) / (double)PCNSF_SR_INT;
                double sf_pos = (t_sec * (double)PCNSF_SR_F0 + (double)pad16) / 256.0;
                int j0 = (int)floor(sf_pos);
                int j1 = j0 + 1;
                if (j0 < 0) j0 = 0;
                if (j0 >= (int)n_sf) j0 = (int)n_sf - 1;
                if (j1 < 0) j1 = 0;
                if (j1 >= (int)n_sf) j1 = (int)n_sf - 1;
                double w = sf_pos - floor(sf_pos);
                if (w < 0.0) w = 0.0;
                if (w > 1.0) w = 1.0;
                double f0_0 = p->swift_out_f64 ? ((const double *)pd)[j0] : (double)((const float *)pd)[j0];
                double f0_1 = p->swift_out_f64 ? ((const double *)pd)[j1] : (double)((const float *)pd)[j1];
                double c0 = (double)cd[j0], c1 = (double)cd[j1];
                double c_interp = (1.0 - w) * c0 + w * c1;
                double f_out = 0.0;
                if (c0 >= 0.25 && c1 >= 0.25 && f0_0 > 45.0 && f0_1 > 45.0) {
                    f_out = exp((1.0 - w) * log(f0_0) + w * log(f0_1));
                } else if (c0 >= 0.25 && f0_0 > 45.0 && w < 0.5) {
                    f_out = f0_0;
                } else if (c1 >= 0.25 && f0_1 > 45.0 && w >= 0.5) {
                    f_out = f0_1;
                }
                out_f0[t] = (float)f_out;
                /* Smooth continuous voicing probability [0..1] aligned to 0.25 confidence floor */
                double vp = (f_out > 45.0) ? clampd((c_interp - 0.25) / 0.35, 0.0, 1.0) : 0.0;
                out_vprob[t] = (float)vp;
            }
            ok = 1;
        }
        pcnsf_consume_st(p->api, s1);
        pcnsf_consume_st(p->api, s2);
    }
    pcnsf_consume_st(p->api, st);
    for (int i = 0; i < 3; i++) if (ins[i]) p->api->ReleaseValue(ins[i]);
    for (int i = 0; i < 2; i++) if (outs[i]) p->api->ReleaseValue(outs[i]);
    if (!ok) {
        for (int t = 0; t < n_frames; t++) {
            out_f0[t] = vf0_fallback[t];
            out_vprob[t] = (vf0_fallback[t] > 45.0f) ? 1.0f : 0.0f;
        }
    }
    /* Reject isolated 1-frame voiced spikes & apply 3-frame median F0 filter to suppress single-frame octave glitches */
    float f0_tmp[PCNSF_MAX_WIN_F];
    float vp_tmp[PCNSF_MAX_WIN_F];
    for (int t = 0; t < n_frames; t++) {
        f0_tmp[t] = out_f0[t];
        vp_tmp[t] = out_vprob[t];
    }
    for (int t = 1; t + 1 < n_frames; t++) {
        float a = f0_tmp[t - 1], b = f0_tmp[t], c = f0_tmp[t + 1];
        if (b > 45.0f && a <= 45.0f && c <= 45.0f) {
            out_f0[t] = 0.0f;
            vp_tmp[t] = 0.0f;
        } else if (a > 45.0f && b > 45.0f && c > 45.0f) {
            /* 3-element median kills single-frame 2x/0.5x F0 errors cleanly */
            float lo = a < b ? a : b;
            float hi = a > b ? a : b;
            out_f0[t] = (c < lo) ? lo : ((c > hi) ? hi : c);
        }
    }
    /* Guard low-confidence vocal-fry / octave-halving drops (multi-frame creak on expressive speakers):
     * compute high-confidence chunk F0 median and repair subharmonic half-F0 / double-F0 glitches. */
    {
        float hc[PCNSF_MAX_WIN_F];
        int nhc = 0;
        for (int t = 0; t < n_frames; t++) {
            if (out_f0[t] > 45.0f && vp_tmp[t] >= 0.72f) hc[nhc++] = out_f0[t];
        }
        if (nhc >= 4) {
            for (int i = 1; i < nhc; i++) {
                float key = hc[i];
                int j = i - 1;
                while (j >= 0 && hc[j] > key) { hc[j + 1] = hc[j]; j--; }
                hc[j + 1] = key;
            }
            float med_f0 = hc[nhc / 2];
            for (int t = 0; t < n_frames; t++) {
                float f = out_f0[t];
                if (f <= 45.0f || vp_tmp[t] >= 0.85f) continue;
                if (f < 0.62f * med_f0) {
                    float f2 = 2.0f * f;
                    if (f2 >= 0.72f * med_f0 && f2 <= 1.32f * med_f0) {
                        out_f0[t] = f2;
                    } else if (vp_tmp[t] < 0.45f) {
                        out_f0[t] = 0.68f * med_f0;
                    }
                } else if (f > 1.72f * med_f0) {
                    float fh = 0.5f * f;
                    if (fh >= 0.72f * med_f0 && fh <= 1.32f * med_f0) {
                        out_f0[t] = fh;
                    }
                }
            }
        }
    }
    /* 3-tap [0.25, 0.50, 0.25] smoothing on voicing probability prevents breathy warp-coordinate jitter */
    for (int t = 0; t < n_frames; t++) {
        if (out_f0[t] <= 45.0f) {
            out_vprob[t] = 0.0f;
        } else {
            float vl = (t > 0) ? vp_tmp[t - 1] : vp_tmp[t];
            float vr = (t + 1 < n_frames) ? vp_tmp[t + 1] : vp_tmp[t];
            out_vprob[t] = 0.25f * vl + 0.50f * vp_tmp[t] + 0.25f * vr;
        }
    }
}

/* Execute one streaming PC-NSF-HiFiGAN chunk (STFT -> Fant warp -> 128-Mel -> SwiftF0 -> ONNX -> SOLA -> 48k) */
static int pcnsf_infer_chunk(PcNsfEngine *p, const float *win44, const float *vf0_fb,
                             int chunk_f, const PcNsfCtl *ctl, float *out48, int out48_cap) {
    pthread_mutex_lock(&p->state_lock);
    if (!__atomic_load_n(&p->ready, __ATOMIC_ACQUIRE) || !p->sess_voc) {
        pthread_mutex_unlock(&p->state_lock);
        return 0;
    }

    const int n_frames = PCNSF_LEFT_F + chunk_f + PCNSF_RIGHT_F;
    const int n44 = (n_frames - 1) * PCNSF_HOP + PCNSF_NFFT;
    const int chunk44 = chunk_f * PCNSF_HOP;

    /* Silence bypass on active chunk + STFT/lookahead margin (saves 100% CPU during pauses!) */
    int act_s = PCNSF_LEFT_F * PCNSF_HOP;
    int act_e = n44;
    double sq = 0.0;
    for (int i = act_s; i < act_e; i++) sq += (double)win44[i] * (double)win44[i];
    double rms = sqrt(sq / (double)(act_e - act_s > 0 ? (act_e - act_s) : 1));
    double sil_thr = (ctl->silence_thr > 0.0004) ? ctl->silence_thr : 0.0008;

    float seg44[PCNSF_MAX_OUT44];
    if (rms < sil_thr) {
        memset(seg44, 0, sizeof(float) * (size_t)chunk44);
        if (p->have_sola) {
            for (int i = 0; i < PCNSF_SOLA_LEN && i < chunk44; i++) {
                float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(PCNSF_SOLA_LEN - 1));
                seg44[i] = p->sola_tail[i] * (1.0f - a);
            }
            p->have_sola = 0;
            memset(p->sola_tail, 0, sizeof(p->sola_tail));
        }
    } else {
        double t0 = pcnsf_now_ms();

        /* 1. Neural SwiftF0 pitch + continuous voicing probability aligned to STFT centers */
        float raw_f0[PCNSF_MAX_WIN_F];
        float vprob[PCNSF_MAX_WIN_F];
        float sh_f0[PCNSF_MAX_WIN_F];
        pcnsf_extract_f0(p, win44, n44, vf0_fb, n_frames, raw_f0, vprob);

        const double pitch_mult = pow(2.0, ctl->shift_st / 12.0);
        const double tgt_hz = (ctl->target_hz > 60.0) ? ctl->target_hz : ((ctl->voice_mode == 1) ? 112.0 : 190.0);
        const double pivot_hz = (ctl->speaker_f0 > 55.0) ? (ctl->speaker_f0 * pitch_mult) : tgt_hz;
        const double inton = clampd(ctl->intonation, 0.60, 1.60);
        const double fm = clampd(ctl->formant, 0.70, 1.45);
        const double light = clampd(ctl->light, 0.0, 1.0);

        for (int t = 0; t < n_frames; t++) {
            double f = (double)raw_f0[t];
            if (f > 45.0) {
                double fs = f * pitch_mult;
                /* Asymmetric clamped intonation law matching psola.h: lifts feminine upward melody while
                 * damping downward phrase-end dips so endings never drop back into male chest/creak! */
                if (fabs(inton - 1.0) > 1e-3 && fabs(ctl->shift_st) > 0.25) {
                    double dev_st = clampd(12.0 * log2(fs / pivot_hz), -8.0, 8.0);
                    double kk = inton - 1.0;
                    double cst;
                    if (ctl->voice_mode == 1 && inton < 1.0)
                        cst = clampd(dev_st > 0.0 ? kk * dev_st : 0.5 * kk * dev_st, -4.0, 4.0);
                    else
                        cst = clampd(dev_st > 0.0 ? kk * dev_st : 0.3 * kk * dev_st, -4.0, 4.0);
                    if (ctl->voice_mode == 0 && dev_st < -3.5)
                        cst += clampd((-3.5 - dev_st) * 0.20, 0.0, 1.0);
                    fs *= pow(2.0, cst / 12.0);
                }
                if (ctl->voice_mode == 1 && fs < 78.0) {
                    fs = 78.0 - 8.0 * tanh((78.0 - fs) / 8.0);
                } else if (ctl->voice_mode == 0 && tgt_hz >= 175.0 && ctl->shift_st >= 2.0 && fs < 142.0) {
                    fs = 142.0 - 14.0 * tanh((142.0 - fs) / 14.0);
                }
                sh_f0[t] = (float)clampd(fs, 55.0, 950.0);
            } else {
                sh_f0[t] = 0.0f; /* uv=zero strictly preserves crisp breaths & consonants! */
            }
        }

        /* 2. Exact 2048-pt STFT -> Voiced-only C1 Fant warp + fixed LF tilt + sub-F0 leak trim -> 128 Slaney Mel */
        float mel_buf[(PCNSF_MAX_WIN_F + 2 * PCNSF_EDGE_PAD) * PCNSF_MELS];
        float sh_f0_pad[PCNSF_MAX_WIN_F + 2 * PCNSF_EDGE_PAD];
        double xbuf[PCNSF_NFFT], re[PCNSF_NBINS], im[PCNSF_NBINS];
        float mag[PCNSF_NBINS], mag_w[PCNSF_NBINS];
        const double bin_hz = (double)PCNSF_SR_INT / (double)PCNSF_NFFT;

        /* Cache strictly monotone C1-continuous Fant warp map (with HF taper >5.5 kHz to keep /z,v/ crisp!)
         * + perceptually grounded LF spectral tilt (Fem: trim sub-350 Hz chest & lift clarity; Masc: opposite). */
        if (!p->cache_valid || p->cache_vmode != ctl->voice_mode ||
            fabs(p->cache_fm - fm) > 1e-4 || fabs(p->cache_light - light) > 1e-4) {
            const double a_lo  = 1.0 + (fm - 1.0) * (ctl->voice_mode == 0 ? 0.85 : 0.90);
            const double a_mid = fm;
            const double a_hi  = 1.0 + (fm - 1.0) * (ctl->voice_mode == 0 ? 0.50 : 0.65);
            double src_f = 0.0;
            for (int k = 0; k < PCNSF_NBINS; k++) {
                double fk = (double)k * bin_hz;
                if (k > 0) {
                    double fm_hz = ((double)k - 0.5) * bin_hz;
                    double s1 = pcnsf_smoothstep(650.0, 1150.0, fm_hz);
                    double s2 = pcnsf_smoothstep(3400.0, 5000.0, fm_hz);
                    double s3 = pcnsf_smoothstep(5500.0, 9000.0, fm_hz);
                    double a_lm = (1.0 - s1) * a_lo + s1 * a_mid;
                    double a_lmh = (1.0 - s2) * a_lm + s2 * a_hi;
                    double alpha = (1.0 - s3) * a_lmh + s3 * 1.0;
                    if (alpha < 0.65) alpha = 0.65;
                    src_f += bin_hz / alpha;
                }
                double sk = src_f / bin_hz;
                if (sk < 0.0) sk = 0.0;
                if (sk > (double)(PCNSF_NBINS - 1)) sk = (double)(PCNSF_NBINS - 1);
                p->cached_src_bin[k] = (float)sk;

                double tdb = 0.0;
                if (light > 0.01) {
                    double lo_w = 1.0 - pcnsf_smoothstep(180.0, 480.0, fk);
                    double hi_w = pcnsf_smoothstep(1600.0, 4200.0, fk) * (1.0 - pcnsf_smoothstep(9500.0, 14500.0, fk));
                    if (ctl->voice_mode == 0) {
                        /* Fem: trim sub-350 Hz chest mud, lift 2-9 kHz clarity/air smoothly */
                        tdb = (-1.8 * lo_w + 1.2 * hi_w) * light;
                    } else {
                        /* Masc: add sub-350 Hz chest warmth, soften upper brightness */
                        tdb = (2.0 * lo_w - 1.5 * hi_w) * light;
                    }
                }
                p->cached_tilt_lin[k] = (float)pow(10.0, tdb / 20.0);
            }
            p->cache_vmode = ctl->voice_mode;
            p->cache_fm = fm;
            p->cache_light = light;
            p->cache_valid = 1;
        }
        const float *src_bin = p->cached_src_bin;
        const float *tilt_lin = p->cached_tilt_lin;

        for (int t = 0; t < n_frames; t++) {
            const float *fr = win44 + t * PCNSF_HOP;
            for (int n = 0; n < PCNSF_NFFT; n++) xbuf[n] = (double)fr[n] * p->hann[n];
            n3k0_rfft_fwd(&p->rfft, xbuf, re, im);
            for (int k = 0; k < PCNSF_NBINS; k++) {
                mag[k] = (float)sqrt(re[k] * re[k] + im[k] * im[k] + 1e-9);
            }
            const float *m_use = mag;
            float vp = vprob[t];
            double f_in = (double)raw_f0[t];
            double f_sh = (double)sh_f0[t];
            int shift_up = (f_in > 45.0 && f_sh > 1.15 * f_in);
            int shift_dn = (f_in > 45.0 && f_sh > 45.0 && f_sh < 0.85 * f_in);
            int do_warp = (vp > 0.01f && (fabs(fm - 1.0) > 1e-3 || light > 0.01 || shift_up || shift_dn));
            if (do_warp) {
                /* Direct real-STFT C1 Fant magnitude warp preserves exact natural inter-harmonic
                 * energy distribution (in-distribution for PC-NSF-HiFiGAN!).
                 *  - M->F upward shift: trim sub-F0 male chest leak (< 0.78 * f_sh, safely below the
                 *    +/-43 Hz Hann mainlobe of female H1!) down to -13 dB.
                 *  - F->M downward shift: supply gentle, energy-calibrated H1 fundamental support at f_sh
                 *    so PC-NSF's sine-harmonic excitation locks cleanly onto the masculine fundamental. */
                double fm_h1_tgt = 0.0;
                if (shift_dn) {
                    int k1_lo = (int)floor(0.75 * f_in / bin_hz);
                    int k1_hi = (int)ceil(1.28 * f_in / bin_hz);
                    if (k1_lo < 1) k1_lo = 1;
                    if (k1_hi >= PCNSF_NBINS) k1_hi = PCNSF_NBINS - 1;
                    double h1_mag = 0.0;
                    for (int k = k1_lo; k <= k1_hi; k++) if (mag[k] > h1_mag) h1_mag = mag[k];
                    fm_h1_tgt = 0.14 * h1_mag * (1.0 + 0.12 * light);
                }
                const double sub_lo = 0.50 * f_sh;
                const double sub_hi = 0.78 * f_sh;
                for (int k = 0; k < PCNSF_NBINS; k++) {
                    double fk = (double)k * bin_hz;
                    double sk = (double)k + (double)vp * ((double)src_bin[k] - (double)k);
                    if (sk < 0.0) sk = 0.0;
                    if (sk > (double)(PCNSF_NBINS - 1)) sk = (double)(PCNSF_NBINS - 1);
                    int k0 = (int)sk;
                    int k1 = (k0 + 1 < PCNSF_NBINS) ? (k0 + 1) : k0;
                    double a = sk - (double)k0;
                    double mv = (double)mag[k0] + a * ((double)mag[k1] - (double)mag[k0]);
                    double tscale = 1.0 + (double)vp * ((double)tilt_lin[k] - 1.0);
                    double out_m = mv * tscale;
                    if (shift_up && fk < sub_hi) {
                        double g_sub = 0.28 + 0.72 * pcnsf_smoothstep(sub_lo, sub_hi, fk);
                        out_m *= (1.0 - (double)vp * (1.0 - g_sub));
                    } else if (shift_dn && fm_h1_tgt > 1e-5 && fk >= 0.68 * f_sh && fk <= 1.45 * f_sh) {
                        double z = (fk - f_sh) / fmax(0.18 * f_sh, 18.0);
                        double h1_lobe = fm_h1_tgt * exp(-0.5 * z * z) * (double)vp;
                        if (h1_lobe > out_m) out_m = h1_lobe;
                    }
                    mag_w[k] = (float)out_m;
                }
                m_use = mag_w;
            }
            float *dst = mel_buf + (t + PCNSF_EDGE_PAD) * PCNSF_MELS;
            for (int b = 0; b < PCNSF_MELS; b++) {
                const float *fb = p->mel_fb[b];
                int k0 = p->mel_k0[b], k1 = p->mel_k1[b];
                double acc = 0.0;
                for (int k = k0; k < k1; k++) acc += (double)fb[k] * (double)m_use[k];
                if (acc < 1e-5) acc = 1e-5;
                dst[b] = (float)log(acc);
            }
            sh_f0_pad[t + PCNSF_EDGE_PAD] = sh_f0[t];
        }

        /* Replicate 2 edge frames on both left and right (0.0 ms latency!) so conv_pre(k=7)
         * NEVER sees 0.0 (+100 dB) zero-padding inside emitted audio or sola_tail! */
        const int n_in = n_frames + 2 * PCNSF_EDGE_PAD;
        for (int e = 0; e < PCNSF_EDGE_PAD; e++) {
            memcpy(mel_buf + e * PCNSF_MELS, mel_buf + PCNSF_EDGE_PAD * PCNSF_MELS,
                   sizeof(float) * PCNSF_MELS);
            memcpy(mel_buf + (n_frames + PCNSF_EDGE_PAD + e) * PCNSF_MELS,
                   mel_buf + (n_frames + PCNSF_EDGE_PAD - 1) * PCNSF_MELS,
                   sizeof(float) * PCNSF_MELS);
            sh_f0_pad[e] = sh_f0[0];
            sh_f0_pad[n_frames + PCNSF_EDGE_PAD + e] = sh_f0[n_frames - 1];
        }

        /* 3. Run PC-NSF-HiFiGAN 44.1 kHz ONNX */
        int64_t sh_m[3] = {1, n_in, PCNSF_MELS};
        int64_t sh_f[2] = {1, n_in};
        OrtValue *ins[2] = {NULL, NULL}, *out_v = NULL;
        const char *in_nm[2] = {"mel", "f0"};
        const char *out_nm[1] = {"waveform"};
        OrtStatus *st = p->api->CreateTensorWithDataAsOrtValue(
            p->mem, mel_buf, (size_t)(n_in * PCNSF_MELS) * sizeof(float), sh_m, 3,
            ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[0]);
        if (!st) st = p->api->CreateTensorWithDataAsOrtValue(
            p->mem, sh_f0_pad, (size_t)n_in * sizeof(float), sh_f, 2,
            ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[1]);
        if (!st) st = p->api->Run(p->sess_voc, NULL, in_nm, (const OrtValue *const *)ins, 2, out_nm, 1, &out_v);

        int voc_ok = 0;
        if (!st && out_v) {
            size_t wn = 0;
            float *wd = NULL;
            const int s0 = (PCNSF_LEFT_F + PCNSF_EDGE_PAD) * PCNSF_HOP;
            int voc_chk = n3k0_ort_check_tensor(p->api, out_v, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                                                (size_t)(s0 + chunk44), &wn);
            OrtStatus *ws_d = voc_chk ? p->api->GetTensorMutableData(out_v, (void **)&wd) : NULL;
            if (voc_chk && !ws_d && wd) {
                int best_d = 0;
                int was_have_sola = p->have_sola;
                if (was_have_sola && s0 >= PCNSF_SOLA_HALF && s0 + PCNSF_SOLA_HALF + PCNSF_SOLA_LEN <= (int)wn) {
                    float te = 0.0f;
                    for (int i = 0; i < PCNSF_SOLA_LEN; i++) te += p->sola_tail[i] * p->sola_tail[i];
                    if (te > 1e-8f) {
                        float te2 = 0.0f;
                        for (int i = 0; i < PCNSF_SOLA_LEN; i += 2) te2 += p->sola_tail[i] * p->sola_tail[i];
                        float best_sc = -2.0f;
                        for (int pass = 0; pass < 2; pass++) {
                            int lo = pass ? (best_d - 1) : -PCNSF_SOLA_HALF;
                            int hi = pass ? (best_d + 1) : PCNSF_SOLA_HALF;
                            int step = pass ? 1 : 2;
                            int istr = pass ? 1 : 2;
                            float te_u = pass ? te : te2;
                            if (lo < -PCNSF_SOLA_HALF) lo = -PCNSF_SOLA_HALF;
                            if (hi > PCNSF_SOLA_HALF) hi = PCNSF_SOLA_HALF;
                            for (int d = lo; d <= hi; d += step) {
                                const float *c = wd + s0 + d;
                                float dot = 0.0f, ce = 0.0f;
                                for (int i = 0; i < PCNSF_SOLA_LEN; i += istr) {
                                    dot += p->sola_tail[i] * c[i];
                                    ce += c[i] * c[i];
                                }
                                float cc = dot / sqrtf(te_u * ce + 1e-12f);
                                float dn = (float)d / (float)PCNSF_SOLA_HALF;
                                float sc = cc - 0.02f * dn * dn;
                                if (sc > best_sc) { best_sc = sc; best_d = d; }
                            }
                        }
                        if (best_sc < 0.20f) best_d = 0;
                    }
                }
                int sidx = s0 + best_d;
                if (sidx < 0) sidx = 0;
                if (sidx + chunk44 > (int)wn) sidx = (int)wn - chunk44;
                if (sidx < 0) sidx = 0;
                for (int i = 0; i < chunk44; i++) {
                    float v = wd[sidx + i];
                    seg44[i] = isfinite(v) ? v : 0.0f;
                }
                if (was_have_sola && chunk44 >= PCNSF_SOLA_LEN) {
                    for (int i = 0; i < PCNSF_SOLA_LEN; i++) {
                        float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(PCNSF_SOLA_LEN - 1));
                        seg44[i] = p->sola_tail[i] * (1.0f - a) + seg44[i] * a;
                    }
                } else if (!was_have_sola) {
                    /* Soft 2 ms onset fade-in after silence bypass eliminates wake-up click */
                    const int f_on = (88 < chunk44) ? 88 : chunk44;
                    for (int i = 0; i < f_on; i++) {
                        float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(f_on > 1 ? (f_on - 1) : 1));
                        seg44[i] *= a;
                    }
                }
                if (sidx + chunk44 + PCNSF_SOLA_LEN <= (int)wn) {
                    for (int i = 0; i < PCNSF_SOLA_LEN; i++) {
                        float v = wd[sidx + chunk44 + i];
                        p->sola_tail[i] = isfinite(v) ? v : 0.0f;
                    }
                    p->have_sola = 1;
                } else {
                    p->have_sola = 0;
                }
                voc_ok = 1;
            }
            pcnsf_consume_st(p->api, ws_d);
        }
        if (!voc_ok) {
            if (!p->warned_run) {
                n3k0_logf(N3K0_LOG_WARN, "PC-NSF-HiFiGAN inference failed: %s",
                          (st && p->api) ? p->api->GetErrorMessage(st) : "tensor error");
                p->warned_run = 1;
            }
            p->have_sola = 0;
            memset(p->sola_tail, 0, sizeof(p->sola_tail));
            memset(seg44, 0, sizeof(float) * (size_t)chunk44);
        }
        pcnsf_consume_st(p->api, st);
        if (ins[0]) p->api->ReleaseValue(ins[0]);
        if (ins[1]) p->api->ReleaseValue(ins[1]);
        if (out_v) p->api->ReleaseValue(out_v);

        double el = pcnsf_now_ms() - t0;
        if (el < 0.0) el = 0.0;
        if (el > 9999.0) el = 9999.0;
        __atomic_store_n(&p->last_ms_x10, (int)llround(el * 10.0), __ATOMIC_RELEASE);
    }

    /* 4. Continuous 44.1 -> 48 kHz Blackman-sinc polyphase upsampling (doubled ring: zero memmove) */
    const double up_step = (double)PCNSF_SR_INT / (double)PCNSF_SR_EXT; /* 147 / 160 = 0.91875 */
    int n48 = 0;
    for (int i = 0; i < chunk44; i++) {
        p->up_hist[p->up_pos] = seg44[i];
        p->up_hist[p->up_pos + PCNSF_SINC_TAPS] = seg44[i];
        p->up_pos = (p->up_pos + 1) & (PCNSF_SINC_TAPS - 1);
        const float *uh = p->up_hist + p->up_pos;
        while (p->up_phase < 1.0 && n48 < out48_cap) {
            out48[n48++] = pcnsf_sinc_eval(p, uh, p->up_phase);
            p->up_phase += up_step;
        }
        p->up_phase -= 1.0;
    }

    pthread_mutex_unlock(&p->state_lock);
    return n48;
}

static void *pcnsf_worker_loop(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    PcNsfEngine *p = (PcNsfEngine *)arg;
    float local_win[PCNSF_MAX_WIN44];
    float local_vf0[PCNSF_MAX_WIN_F];
    float local_out[PCNSF_MAX_OUT48];
    uint32_t last_seq = 0u;
    while (!__atomic_load_n(&p->work_stop, __ATOMIC_ACQUIRE)) {
        uint32_t jseq = __atomic_load_n(&p->job_seq, __ATOMIC_ACQUIRE);
        if (jseq != last_seq) {
            last_seq = jseq;
            int cf = p->job_chunk_f;
            uint32_t my_gen = p->job_gen;
            PcNsfCtl ctl = p->job_ctl;
            memcpy(local_win, p->job_win44, sizeof(local_win));
            memcpy(local_vf0, p->job_vf0, sizeof(local_vf0));
            __atomic_store_n(&p->job_consumed_seq, jseq, __ATOMIC_RELEASE);
            if (my_gen != __atomic_load_n(&p->reset_gen, __ATOMIC_ACQUIRE)) continue;
            if (my_gen != p->worker_gen) {
                pthread_mutex_lock(&p->state_lock);
                p->have_sola = 0;
                memset(p->sola_tail, 0, sizeof(p->sola_tail));
                memset(p->up_hist, 0, sizeof(p->up_hist));
                p->up_pos = 0;
                p->up_phase = 0.0;
                pthread_mutex_unlock(&p->state_lock);
                p->worker_gen = my_gen;
            }
            int n48 = pcnsf_infer_chunk(p, local_win, local_vf0, cf, &ctl, local_out, PCNSF_MAX_OUT48);
            if (n48 > 0 && my_gen == __atomic_load_n(&p->reset_gen, __ATOMIC_ACQUIRE) &&
                !__atomic_load_n(&p->work_stop, __ATOMIC_ACQUIRE)) {
                uint32_t dw = __atomic_load_n(&p->done_w, __ATOMIC_RELAXED);
                uint32_t dr = __atomic_load_n(&p->done_r, __ATOMIC_ACQUIRE);
                if ((uint32_t)(dw - dr) < 2u) {
                    int slot = (int)(dw & 1u);
                    memcpy(p->done_out48[slot], local_out, (size_t)n48 * sizeof(float));
                    p->done_n48[slot] = n48;
                    p->done_gen[slot] = my_gen;
                    __atomic_store_n(&p->done_w, dw + 1u, __ATOMIC_RELEASE);
                }
            }
            continue;
        }
        n3k0_wake_wait_ms(&p->work_wake, 200);
    }
    return NULL;
}

static void *pcnsf_ctrl_loop(void *arg) {
    PcNsfEngine *p = (PcNsfEngine *)arg;
    for (;;) {
        pthread_mutex_lock(&p->ctrl_lock);
        while (p->ctrl_cmd == 0 && !p->ctrl_stop) pthread_cond_wait(&p->ctrl_cv, &p->ctrl_lock);
        if (p->ctrl_stop) {
            pthread_mutex_unlock(&p->ctrl_lock);
            break;
        }
        int cmd = p->ctrl_cmd;
        char path[1024] = {0};
        int ep = p->req_ep;
        int ll = p->req_low_lat;
        if (cmd == 1) snprintf(path, sizeof(path), "%s", p->req_path);
        uint32_t gen = __atomic_load_n(&p->ctrl_gen, __ATOMIC_ACQUIRE);
        p->ctrl_cmd = 0;
        pthread_mutex_unlock(&p->ctrl_lock);

        if (cmd == 1) {
            pcnsf_load_sync_impl(p, path, ep, ll, 1, gen);
            pthread_mutex_lock(&p->ctrl_lock);
            if (p->ctrl_cmd == 0) __atomic_store_n(&p->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&p->ctrl_lock);
        } else if (cmd == 2) {
            pthread_mutex_lock(&p->state_lock);
            pcnsf_release_sessions(p);
            __atomic_store_n(&p->failed, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&p->state_lock);
            pthread_mutex_lock(&p->ctrl_lock);
            if (p->ctrl_cmd == 0) __atomic_store_n(&p->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&p->ctrl_lock);
        }
    }
    return NULL;
}

static void pcnsf_init(PcNsfEngine *p, int use_async) {
    memset(p, 0, sizeof(*p));
    n3k0_wake_reset(&p->work_wake);
    pcnsf_init_tables(p);
    pthread_mutex_init(&p->state_lock, NULL);
    pthread_mutex_init(&p->ctrl_lock, NULL);
    pthread_cond_init(&p->ctrl_cv, NULL);
    p->use_async = use_async;
    p->active_chunk_f = 6;
    p->underrun_env = 1.0;
}

static void pcnsf_ensure_workers(PcNsfEngine *p) {
    pthread_mutex_lock(&p->ctrl_lock);
    if (p->use_async) {
        if (!__atomic_load_n(&p->work_started, __ATOMIC_ACQUIRE)) {
            if (n3k0_wake_init(&p->work_wake) == 0) {
                __atomic_store_n(&p->work_stop, 0, __ATOMIC_RELEASE);
                if (pthread_create(&p->work_th, NULL, pcnsf_worker_loop, p) == 0)
                    __atomic_store_n(&p->work_started, 1, __ATOMIC_RELEASE);
            }
        }
        if (!__atomic_load_n(&p->ctrl_started, __ATOMIC_ACQUIRE)) {
            p->ctrl_stop = 0;
            if (pthread_create(&p->ctrl_th, NULL, pcnsf_ctrl_loop, p) == 0)
                __atomic_store_n(&p->ctrl_started, 1, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&p->ctrl_lock);
}

static int pcnsf_load_sync(PcNsfEngine *p, const char *path, int ep_pref, int low_latency) {
    pcnsf_ensure_workers(p);
    return pcnsf_load_sync_impl(p, path, ep_pref, low_latency, 0, 0u);
}

static void pcnsf_request_load_async(PcNsfEngine *p, const char *path, int ep_pref, int low_latency) {
    __atomic_store_n(&p->ready, 0, __ATOMIC_RELEASE);
    pcnsf_ensure_workers(p);
    if (!__atomic_load_n(&p->ctrl_started, __ATOMIC_ACQUIRE) ||
        (p->use_async && !__atomic_load_n(&p->work_started, __ATOMIC_ACQUIRE))) {
        if (!p->use_async) pcnsf_load_sync(p, path, ep_pref, low_latency);
        else {
            __atomic_store_n(&p->loading, 0, __ATOMIC_RELEASE);
            __atomic_store_n(&p->failed, 1, __ATOMIC_RELEASE);
        }
        return;
    }
    __atomic_add_fetch(&p->reset_gen, 1u, __ATOMIC_ACQ_REL);
    pthread_mutex_lock(&p->ctrl_lock);
    snprintf(p->req_path, sizeof(p->req_path), "%s", path ? path : "");
    p->req_ep = ep_pref;
    p->req_low_lat = low_latency ? 1 : 0;
    __atomic_add_fetch(&p->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&p->failed, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&p->loading, 1, __ATOMIC_RELEASE);
    p->ctrl_cmd = 1;
    pthread_cond_signal(&p->ctrl_cv);
    pthread_mutex_unlock(&p->ctrl_lock);
}

static void pcnsf_unload_async(PcNsfEngine *p) {
    __atomic_store_n(&p->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&p->reset_gen, 1u, __ATOMIC_ACQ_REL);
    pthread_mutex_lock(&p->ctrl_lock);
    __atomic_add_fetch(&p->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    if (!__atomic_load_n(&p->ctrl_started, __ATOMIC_ACQUIRE)) {
        p->ctrl_cmd = 0;
        pthread_mutex_unlock(&p->ctrl_lock);
        pthread_mutex_lock(&p->state_lock);
        pcnsf_release_sessions(p);
        pthread_mutex_unlock(&p->state_lock);
        return;
    }
    p->ctrl_cmd = 2;
    pthread_cond_signal(&p->ctrl_cv);
    pthread_mutex_unlock(&p->ctrl_lock);
}

static void pcnsf_reset_stream(PcNsfEngine *p) {
    memset(p->dn_hist, 0, sizeof(p->dn_hist));
    p->dn_pos = 0;
    p->dn_phase = 0.0;
    memset(p->in44_ring, 0, sizeof(p->in44_ring));
    p->in44_fill = 0;
    memset(p->f0_hist, 0, sizeof(p->f0_hist));
    p->f0_sub44 = 0;
    p->f0_acc = 0.0f;
    p->f0_cnt = 0;
    p->out_rpos = 0;
    p->out_count = 0;
    p->primed = 0;
    p->prime_started = 0;
    p->prime_wait48 = 0;
    p->underrun_env = 1.0;
    p->last_y = 0.0f;
    if (p->use_async) {
        __atomic_add_fetch(&p->reset_gen, 1u, __ATOMIC_ACQ_REL);
    } else {
        p->have_sola = 0;
        memset(p->sola_tail, 0, sizeof(p->sola_tail));
        memset(p->up_hist, 0, sizeof(p->up_hist));
        p->up_pos = 0;
        p->up_phase = 0.0;
    }
}

static void pcnsf_free(PcNsfEngine *p) {
    pthread_mutex_lock(&p->ctrl_lock);
    int cprev = __atomic_load_n(&p->ctrl_started, __ATOMIC_ACQUIRE);
    pthread_t cth = p->ctrl_th;
    p->ctrl_stop = 1;
    __atomic_store_n(&p->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&p->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&p->ctrl_started, 0, __ATOMIC_RELEASE);
    pthread_cond_signal(&p->ctrl_cv);
    pthread_mutex_unlock(&p->ctrl_lock);
    if (cprev) pthread_join(cth, NULL);

    if (__atomic_load_n(&p->work_started, __ATOMIC_ACQUIRE)) {
        __atomic_store_n(&p->work_stop, 1, __ATOMIC_RELEASE);
        n3k0_wake_signal(&p->work_wake);
        pthread_join(p->work_th, NULL);
        __atomic_store_n(&p->work_started, 0, __ATOMIC_RELEASE);
    }
    n3k0_wake_close(&p->work_wake);

    pthread_mutex_lock(&p->state_lock);
    pcnsf_release_sessions(p);
    if (p->ort_held) {
        n3k0_ort_release();
        p->ort_held = 0;
    }
    p->lib = NULL; p->api = NULL; p->env = NULL; p->mem = NULL;
    pthread_mutex_unlock(&p->state_lock);
    pthread_cond_destroy(&p->ctrl_cv);
    pthread_mutex_destroy(&p->ctrl_lock);
    pthread_mutex_destroy(&p->state_lock);
}

/* Process one mono 48 kHz block (n == 256). 100% wait-free on audio thread! */
static int pcnsf_process(PcNsfEngine *p, const float *in48, float *out48, float *mix_out, int n,
                         float cur_viterbi_f0, const PcNsfCtl *ctl) {
    int ready = __atomic_load_n(&p->ready, __ATOMIC_ACQUIRE);
    int req_cf = ctl->low_latency ? 4 : 6;
    int hotswap_pending = 0;
    if (ready) {
        uint32_t lg = __atomic_load_n(&p->load_gen, __ATOMIC_ACQUIRE);
        if (lg != p->seen_load_gen) {
            if (p->mix <= 1e-6) {
                p->seen_load_gen = lg;
                p->active_chunk_f = req_cf;
                p->pending_chunk_f = 0;
                __atomic_store_n(&p->latency_samples, pcnsf_calc_latency_samples(p, p->active_chunk_f), __ATOMIC_RELEASE);
                pcnsf_reset_stream(p);
            } else {
                hotswap_pending = 1;
            }
        }
    }
    if (req_cf != p->active_chunk_f) {
        if (p->mix <= 1e-6) {
            p->active_chunk_f = req_cf;
            p->pending_chunk_f = 0;
            __atomic_store_n(&p->latency_samples, pcnsf_calc_latency_samples(p, p->active_chunk_f), __ATOMIC_RELEASE);
            pcnsf_reset_stream(p);
        } else {
            p->pending_chunk_f = req_cf;
        }
    } else {
        p->pending_chunk_f = 0;
    }
    int active = (ctl->enable && ready);
    if (!active && p->mix <= 1e-6) {
        if (p->mix != 0.0 || p->primed || p->prime_started || p->prime_wait48 > 0 ||
            p->out_count > 0 || p->in44_fill > 0) {
            p->mix = 0.0;
            pcnsf_reset_stream(p);
        }
        return 0;
    }

    if (p->use_async && __atomic_load_n(&p->work_started, __ATOMIC_ACQUIRE)) {
        uint32_t cur_gen = __atomic_load_n(&p->reset_gen, __ATOMIC_ACQUIRE);
        uint32_t dr = __atomic_load_n(&p->done_r, __ATOMIC_RELAXED);
        uint32_t dw = __atomic_load_n(&p->done_w, __ATOMIC_ACQUIRE);
        while (dr != dw) {
            int slot = (int)(dr & 1u);
            if (p->done_gen[slot] == cur_gen) {
                int dn = p->done_n48[slot];
                for (int s = 0; s < dn && p->out_count < PCNSF_OUT_CAP; s++) {
                    p->out_ring[(p->out_rpos + p->out_count) & PCNSF_OUT_MASK] = p->done_out48[slot][s];
                    p->out_count++;
                }
                if (dn > 0 && p->prime_wait48 <= 0) p->primed = 1;
            }
            dr++;
            __atomic_store_n(&p->done_r, dr, __ATOMIC_RELEASE);
        }
    }

    const int cf = p->active_chunk_f;
    const int n_frames = PCNSF_LEFT_F + cf + PCNSF_RIGHT_F;
    const int win44 = (n_frames - 1) * PCNSF_HOP + PCNSF_NFFT;
    const int chunk44 = cf * PCNSF_HOP;
    const double dn_step = (double)PCNSF_SR_EXT / (double)PCNSF_SR_INT; /* 160 / 147 = 1.088435... */
    const int chunk48_approx = (int)llround((double)chunk44 * 48000.0 / 44100.0);

    for (int i = 0; i < n; i++) {
        float x = isfinite(in48[i]) ? in48[i] : 0.0f;
        p->dn_hist[p->dn_pos] = x;
        p->dn_hist[p->dn_pos + PCNSF_SINC_TAPS] = x;
        p->dn_pos = (p->dn_pos + 1) & (PCNSF_SINC_TAPS - 1);
        const float *dh = p->dn_hist + p->dn_pos;

        while (p->dn_phase < 1.0) {
            float y44 = pcnsf_sinc_eval(p, dh, p->dn_phase);
            p->dn_phase += dn_step;

            /* Append into rolling win44 buffer (newest chunk sits at end) */
            p->in44_ring[win44 - chunk44 + p->in44_fill] = y44;
            p->in44_fill++;

            if (cur_viterbi_f0 > 45.0f) { p->f0_acc += cur_viterbi_f0; p->f0_cnt++; }
            if (++p->f0_sub44 >= PCNSF_HOP) {
                p->f0_sub44 = 0;
                float fm = (p->f0_cnt > 0) ? (p->f0_acc / (float)p->f0_cnt) : 0.0f;
                p->f0_acc = 0.0f; p->f0_cnt = 0;
                memmove(p->f0_hist, p->f0_hist + 1, sizeof(float) * (size_t)(PCNSF_MAX_WIN_F - 1));
                p->f0_hist[PCNSF_MAX_WIN_F - 1] = fm;
            }

            if (p->in44_fill >= chunk44) {
                if (p->use_async) {
                    if (__atomic_load_n(&p->work_started, __ATOMIC_ACQUIRE)) {
                        uint32_t jseq = __atomic_load_n(&p->job_seq, __ATOMIC_RELAXED);
                        uint32_t cseq = __atomic_load_n(&p->job_consumed_seq, __ATOMIC_ACQUIRE);
                        if (jseq == cseq && !hotswap_pending && p->pending_chunk_f == 0) {
                            memcpy(p->job_win44, p->in44_ring, (size_t)win44 * sizeof(float));
                            memcpy(p->job_vf0, p->f0_hist + (PCNSF_MAX_WIN_F - n_frames),
                                   (size_t)n_frames * sizeof(float));
                            p->job_chunk_f = cf;
                            p->job_gen = __atomic_load_n(&p->reset_gen, __ATOMIC_ACQUIRE);
                            p->job_ctl = *ctl;
                            uint32_t nseq = jseq + 1u;
                            if (nseq == 0u) nseq = 1u;
                            if (!p->prime_started) {
                                /* Start decoupled prime countdown AT Job 1 submission (28 ms CPU / 14 ms GPU),
                                 * matching pcnsf_calc_latency_samples to the exact sample & saving -30..40 ms! */
                                p->prime_started = 1;
                                p->prime_wait48 = pcnsf_async_prime_wait48(p, cf);
                            }
                            __atomic_store_n(&p->job_seq, nseq, __ATOMIC_RELEASE);
                            n3k0_wake_signal(&p->work_wake);
                        }
                    }
                } else if (!hotswap_pending && p->pending_chunk_f == 0) {
                    int n48 = pcnsf_infer_chunk(p, p->in44_ring, p->f0_hist + (PCNSF_MAX_WIN_F - n_frames),
                                                cf, ctl, p->sync_out48, PCNSF_MAX_OUT48);
                    for (int s = 0; s < n48 && p->out_count < PCNSF_OUT_CAP; s++) {
                        p->out_ring[(p->out_rpos + p->out_count) & PCNSF_OUT_MASK] = p->sync_out48[s];
                        p->out_count++;
                    }
                    if (n48 > 0) p->primed = 1;
                }
                memmove(p->in44_ring, p->in44_ring + chunk44, (size_t)(win44 - chunk44) * sizeof(float));
                p->in44_fill = 0;
            }
        }
        p->dn_phase -= 1.0;

        if (p->out_count > (unsigned)chunk48_approx * 2u + 1024u) {
            unsigned drop = p->out_count - (unsigned)chunk48_approx;
            p->out_rpos = (p->out_rpos + drop) & PCNSF_OUT_MASK;
            p->out_count -= drop;
        }

        float y = 0.0f;
        if (p->prime_wait48 > 0) {
            p->prime_wait48--;
            if (p->prime_wait48 == 0 && p->out_count > 0) p->primed = 1;
        } else if (p->out_count > 0) {
            if (!p->primed) p->primed = 1;
            y = p->out_ring[p->out_rpos];
            p->out_rpos = (p->out_rpos + 1) & PCNSF_OUT_MASK;
            p->out_count--;
            p->last_y = y;
            if (p->underrun_env < 1.0) {
                p->underrun_env = fmin(1.0, p->underrun_env + 1.0 / 192.0);
                y = (float)((double)y * p->underrun_env);
            }
        } else if (p->primed && p->underrun_env > 0.0) {
            p->underrun_env = fmax(0.0, p->underrun_env - 1.0 / 192.0);
            y = (float)((double)p->last_y * p->underrun_env);
        }

        double tgt = (ctl->dsp_preroll_hold ||
                      (active && !hotswap_pending && p->pending_chunk_f == 0 &&
                       (p->primed || (!p->use_async && p->mix > 0.5))))
                         ? 1.0
                         : 0.0;
        p->mix += 0.0025 * (tgt - p->mix);
        if (p->mix < 1e-6 && tgt == 0.0) p->mix = 0.0;
        if (p->mix > 1.0 - 1e-6 && tgt == 1.0) p->mix = 1.0;

        out48[i] = y;
        mix_out[i] = (float)p->mix;
    }
    return 1;
}

#endif /* N3K0_PCNSF_ENGINE_H */
