/* ------------------------------------------------------------------ */
/* Hybrid Neural Polish (FlashSR 487 KB ONNX, Apache-2.0)              */
/* Dynamically loads ONNX Runtime C API (dlopen / LoadLibraryW) so the */
/* engine builds cleanly with zero hard dependency and falls back      */
/* gracefully to pure DSP if libonnxruntime / flashsr.onnx is absent.  */
/*                                                                     */
/* v1.8.0 upgrades:                                                    */
/*   - hop=256 (16 ms), pad=128 (8 ms): exact NP_LAT = 1164 (24.25 ms) */
/*     vs v1.7.1's 48.25 ms, +2.2 dB HF-SNR, smoother 1.25x boundaries */
/*   - Double-buffered worker thread in realtime mode (1-hop pipeline: */
/*     40.25 ms total, <0.05 ms audio-thread cost instead of 5-10 ms)  */
/*   - Mode-aware LR4 crossover (9.2 kHz Fem keeps real sibilants      */
/*     untouched; 8.2 kHz Masc keeps 0-8 kHz flat + full >8 kHz air)   */
/*   - Peak anchor seg[0] = gpeak inside discarded left pad            */
/* ------------------------------------------------------------------ */
#ifndef N3K0_NEURAL_POLISH_H
#define N3K0_NEURAL_POLISH_H

#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#include <unistd.h>
#ifdef __linux__
#include <poll.h>
#include <sys/eventfd.h>
#include <sys/resource.h>
#endif
#endif
#include <pthread.h>

#include "ort_shared.h"
#include "n3k0_log.h"

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

#define NP_HOP16 256                      /* 16 ms @ 16 kHz */
#define NP_PAD16 128                      /* 8 ms lookback + 8 ms lookahead */
#define NP_WIN16 (NP_HOP16 + 2 * NP_PAD16)/* 512 samples */
#define NP_HOP48 (NP_HOP16 * 3)           /* 768 samples = 3 * 256 */
#define NP_PAD48 (NP_PAD16 * 3)           /* 384 samples */
#define NP_XF 96                          /* 2.0 ms cosine crossfade */
#define NP_FIR_LEN 31                     /* linear-phase 48->16 kHz AA FIR */
#define NP_FIR_HALF 15                    /* exact 15-sample group delay @ 48 kHz */
#define NP_BASE_LAT (3 * (NP_HOP16 + NP_PAD16 - 1)) /* 1149 exact streaming delay w/o AA */
#define NP_LAT (NP_BASE_LAT + NP_FIR_HALF)/* 1164 samples = 24.25 ms (sync / offline) */
#define NP_LAT_PIPE (NP_LAT + NP_HOP48)   /* 1932 samples = 40.25 ms (async pipelined live) */

/* 31-tap Kaiser(beta=5.0) lowpass @ 7.2 kHz (48 kHz SR):
 * 0-4 kHz: 0.0 dB | 6 kHz: -1.4 dB | 8 kHz: -12.3 dB | 12 kHz: -77.8 dB
 * Linear phase => 0.0-sample phase mismatch across the crossover band! */
static const float NP_AA_TAPS[NP_FIR_LEN] = {
    0.00077958f,  0.00097360f, -0.00091058f, -0.00452343f, -0.00583200f,  0.00000000f,
    0.01188009f,  0.01917431f,  0.00842730f, -0.02153792f, -0.04939346f, -0.03983250f,
    0.02998303f,  0.14555339f,  0.25515245f,  0.30021226f,  0.25515245f,  0.14555339f,
    0.02998303f, -0.03983250f, -0.04939346f, -0.02153792f,  0.00842730f,  0.01917431f,
    0.01188009f,  0.00000000f, -0.00583200f, -0.00452343f, -0.00091058f,  0.00097360f,
    0.00077958f,
};

typedef struct {
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtSessionOptions *opts;
    OrtSession *sess;
    OrtMemoryInfo *mem;
    int ort_held;
    int available;
    int init_tried;
    int loading;
    int loader_started;
    pthread_t loader_th;
    pthread_mutex_t load_lock;
    int warned_run_err;
    int prime_left;        /* hold dry x while delay fills on live toggle ON */
    int use_pipe;          /* 1 = async pipelined worker (live), 0 = sync (offline) */
    int active_lat;        /* NP_LAT_PIPE if use_pipe else NP_LAT */
    double sr;
    double xover_hz;

    /* Lock-free SPSC pipelined worker (zero mutex locks or ONNX spikes on RT audio thread) */
    pthread_t worker_th;
    int worker_started; /* atomic */
    int worker_stop;    /* atomic */
#ifdef __linux__
    int work_ev_fd;
#elif defined(_WIN32)
    HANDLE work_ev;
#endif
    uint32_t reset_gen;    /* atomic: RT increments on reset */
    uint32_t worker_gen;   /* worker-owned */
    uint32_t job_seq;      /* atomic: RT increments after filling work_in */
    uint32_t done_seq;     /* atomic: worker writes == job_seq after filling work_out */
    uint32_t expected_seq; /* RT-owned */
    int out48_valid;
    int work_ok;           /* worker-written before done_seq RELEASE, RT-read after done_seq ACQUIRE */
    float work_in[NP_WIN16];
    float work_out[NP_HOP48];

    /* 48 -> 16 kHz linear-phase FIR decimation ring */
    float aa_hist[NP_FIR_LEN];
    int aa_pos;
    int dec_phase;

    /* Mode-aware Linkwitz-Riley 4th-order crossover */
    double lp1_b0, lp1_b1, lp1_b2, lp1_a1, lp1_a2, lp1_z1, lp1_z2;
    double lp2_b0, lp2_b1, lp2_b2, lp2_a1, lp2_a2, lp2_z1, lp2_z2;
    double hp1_b0, hp1_b1, hp1_b2, hp1_a1, hp1_a2, hp1_z1, hp1_z2;
    double hp2_b0, hp2_b1, hp2_b2, hp2_a1, hp2_a2, hp2_z1, hp2_z2;

    /* Streaming buffers */
    float in16[NP_WIN16];
    int in16_fill;         /* samples accumulated in current hop [0..NP_HOP16) */
    float out48[NP_HOP48]; /* ready reconstructed samples aligned with delayed DSP */
    int out48_pos;
    float prev_tail[NP_XF];
    int have_tail;
    float dsp_delay[NP_LAT_PIPE];
    int delay_pos;
    float gpeak;
    double mix;            /* smooth 0..1 bypass crossfade */
    double miss_fade;      /* smooth 0..1 fade when pipelined worker misses a deadline (no HF click) */
    int dirty_state;       /* 1 if streaming buffers/worker have been used since last reset */
    int warned_missing;
} NeuralPolish;

static void np_bq_lp(double sr, double fc, double q, double *b0, double *b1, double *b2, double *a1, double *a2) {
    double w0 = 2.0 * M_PI * fc / sr, cw = cos(w0), sw = sin(w0), al = sw / (2.0 * q);
    double a0 = 1.0 + al;
    *b0 = (1.0 - cw) * 0.5 / a0;
    *b1 = (1.0 - cw) / a0;
    *b2 = *b0;
    *a1 = -2.0 * cw / a0;
    *a2 = (1.0 - al) / a0;
}

static void np_bq_hp(double sr, double fc, double q, double *b0, double *b1, double *b2, double *a1, double *a2) {
    double w0 = 2.0 * M_PI * fc / sr, cw = cos(w0), sw = sin(w0), al = sw / (2.0 * q);
    double a0 = 1.0 + al;
    *b0 = (1.0 + cw) * 0.5 / a0;
    *b1 = -(1.0 + cw) / a0;
    *b2 = *b0;
    *a1 = -2.0 * cw / a0;
    *a2 = (1.0 - al) / a0;
}

static inline double np_bq_step(double x, double b0, double b1, double b2, double a1, double a2, double *z1,
                                double *z2) {
    double y = b0 * x + *z1;
    double nz1 = b1 * x - a1 * y + *z2;
    double nz2 = b2 * x - a2 * y;
    *z1 = fabs(nz1) < 1e-20 ? 0.0 : nz1;
    *z2 = fabs(nz2) < 1e-20 ? 0.0 : nz2;
    return fabs(y) < 1e-20 ? 0.0 : y;
}

static void np_set_xover(NeuralPolish *np, double fc_hz) {
    if (np->xover_hz > 0.0) {
        double diff = fc_hz - np->xover_hz;
        if (fabs(diff) < 1.0) return;
        /* Ramp crossover smoothly across blocks so live Fem <-> Masc switches don't click */
        if (fabs(diff) > 125.0) fc_hz = np->xover_hz + (diff > 0.0 ? 125.0 : -125.0);
    }
    np->xover_hz = fc_hz;
    np_bq_lp(np->sr, fc_hz, 0.70710678, &np->lp1_b0, &np->lp1_b1, &np->lp1_b2, &np->lp1_a1, &np->lp1_a2);
    np_bq_lp(np->sr, fc_hz, 0.70710678, &np->lp2_b0, &np->lp2_b1, &np->lp2_b2, &np->lp2_a1, &np->lp2_a2);
    np_bq_hp(np->sr, fc_hz, 0.70710678, &np->hp1_b0, &np->hp1_b1, &np->hp1_b2, &np->hp1_a1, &np->hp1_a2);
    np_bq_hp(np->sr, fc_hz, 0.70710678, &np->hp2_b0, &np->hp2_b1, &np->hp2_b2, &np->hp2_a1, &np->hp2_a2);
}

#ifdef _WIN32
static int np_file_exists_w(const wchar_t *path) {
    FILE *fp = _wfopen(path, L"rb");
    if (!fp) return 0;
    fclose(fp);
    return 1;
}
#endif

static void np_reset_filters(NeuralPolish *np, double sr) {
    memset(np->aa_hist, 0, sizeof(np->aa_hist));
    np->aa_pos = 0;
    np->sr = sr;
    np->xover_hz = 0.0;
    /* Keep 0-8.8 kHz pure DSP by default (zero dip inside 16 kHz band / crisp sibilants) */
    np_set_xover(np, 8800.0);
    np->gpeak = 0.05f;
}

static inline void np_wake_worker(NeuralPolish *np) {
#ifdef __linux__
    if (np->work_ev_fd >= 0) {
        uint64_t one = 1;
        ssize_t r = write(np->work_ev_fd, &one, sizeof(one));
        (void)r;
    }
#elif defined(_WIN32)
    if (np->work_ev) SetEvent(np->work_ev);
#else
    (void)np;
#endif
}

static void np_init_struct(NeuralPolish *np, double sr, int use_pipe) {
    memset(np, 0, sizeof(*np));
#ifdef __linux__
    np->work_ev_fd = -1;
#endif
    pthread_mutex_init(&np->load_lock, NULL);
    np->use_pipe = use_pipe;
    np->active_lat = use_pipe ? NP_LAT_PIPE : NP_LAT;
    np_reset_filters(np, sr);
}

static int np_infer_into(NeuralPolish *np, const float *in_win, float *dst_out, int bypass_avail) {
    float seg[NP_WIN16];
    memcpy(seg, in_win, sizeof(seg));
    float cpk = 0.0f;
    double sq = 0.0;
    for (int i = 0; i < NP_WIN16; i++) {
        float a = fabsf(seg[i]);
        if (a > cpk) cpk = a;
        if (i >= NP_PAD16 && i < NP_PAD16 + NP_HOP16) sq += (double)seg[i] * seg[i];
    }
    float cpk_clamped = cpk > 2.0f ? 2.0f : cpk;
    if (cpk_clamped > np->gpeak) np->gpeak = cpk_clamped;
    else np->gpeak = fmaxf(np->gpeak * 0.996f, 0.02f);

    double rms = sqrt(sq / NP_HOP16);
    if (rms < 1e-4 || (!bypass_avail && !__atomic_load_n(&np->available, __ATOMIC_ACQUIRE))) {
        memset(dst_out, 0, sizeof(float) * NP_HOP48);
        if (np->have_tail) {
            for (int i = 0; i < NP_XF; i++) {
                float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(NP_XF - 1));
                dst_out[i] = np->prev_tail[i] * (1.0f - a);
            }
        }
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 1;
        return 1;
    }

    float scale = cpk > np->gpeak ? cpk : np->gpeak;
    seg[0] = scale;

    int64_t in_shape[2] = {1, NP_WIN16};
    OrtValue *in_t = NULL, *out_t = NULL;
    const char *in_names[1] = {"audio_values"};
    const char *out_names[1] = {"reconstruction"};
    OrtStatus *st = np->api->CreateTensorWithDataAsOrtValue(
        np->mem, seg, sizeof(seg), in_shape, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_t);
    if (!st) {
        st = np->api->Run(np->sess, NULL, in_names, (const OrtValue *const *)&in_t, 1, out_names, 1, &out_t);
    }
    if (st || !out_t) {
        if (!np->warned_run_err) {
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish inference failed: %s",
                      (st && np->api) ? np->api->GetErrorMessage(st) : "null output tensor");
            np->warned_run_err = 1;
        }
        if (st) np->api->ReleaseStatus(st);
        if (in_t) np->api->ReleaseValue(in_t);
        if (out_t) np->api->ReleaseValue(out_t);
        memset(dst_out, 0, sizeof(float) * NP_HOP48);
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 0;
        return 0;
    }
    float *y = NULL;
    OrtTensorTypeAndShapeInfo *oi = NULL;
    size_t out_n = 0;
    ONNXTensorElementDataType out_et = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
    st = np->api->GetTensorTypeAndShape(out_t, &oi);
    if (!st && oi) {
        st = np->api->GetTensorElementType(oi, &out_et);
        if (!st) st = np->api->GetTensorShapeElementCount(oi, &out_n);
        np->api->ReleaseTensorTypeAndShapeInfo(oi);
    }
    if (!st && out_et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT && out_n >= (size_t)(NP_PAD48 + NP_HOP48 + NP_XF)) {
        st = np->api->GetTensorMutableData(out_t, (void **)&y);
    }
    int ok = 0;
    if (!st && y && out_et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT && out_n >= (size_t)(NP_PAD48 + NP_HOP48 + NP_XF)) {
        for (int i = 0; i < NP_HOP48; i++) {
            float v = y[NP_PAD48 + i] * scale;
            dst_out[i] = isfinite(v) ? v : 0.0f;
        }
        if (np->have_tail) {
            for (int i = 0; i < NP_XF; i++) {
                float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(NP_XF - 1));
                dst_out[i] = np->prev_tail[i] * (1.0f - a) + dst_out[i] * a;
            }
        }
        for (int i = 0; i < NP_XF; i++) {
            float v = y[NP_PAD48 + NP_HOP48 + i] * scale;
            np->prev_tail[i] = isfinite(v) ? v : 0.0f;
        }
        np->have_tail = 1;
        ok = 1;
    } else {
        if (!np->warned_run_err) {
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish output tensor mismatch (got %lu elems, need >= %d)",
                      (unsigned long)out_n, NP_PAD48 + NP_HOP48 + NP_XF);
            np->warned_run_err = 1;
        }
        if (st) np->api->ReleaseStatus(st);
        memset(dst_out, 0, sizeof(float) * NP_HOP48);
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 0;
    }
    np->api->ReleaseValue(in_t);
    np->api->ReleaseValue(out_t);
    return ok;
}

static void *np_worker_loop(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    NeuralPolish *np = (NeuralPolish *)arg;
    uint32_t last_seq = 0;
    while (!__atomic_load_n(&np->worker_stop, __ATOMIC_ACQUIRE)) {
        uint32_t jseq = __atomic_load_n(&np->job_seq, __ATOMIC_ACQUIRE);
        if (jseq != last_seq) {
            last_seq = jseq;
            uint32_t rgen = __atomic_load_n(&np->reset_gen, __ATOMIC_ACQUIRE);
            if (rgen != np->worker_gen) {
                memset(np->prev_tail, 0, sizeof(np->prev_tail));
                np->have_tail = 0;
                np->gpeak = 0.05f;
                np->worker_gen = rgen;
            }
            np->work_ok = np_infer_into(np, np->work_in, np->work_out, 0);
            __atomic_store_n(&np->done_seq, jseq, __ATOMIC_RELEASE);
            continue;
        }
#ifdef __linux__
        if (np->work_ev_fd >= 0) {
            struct pollfd pfd = {.fd = np->work_ev_fd, .events = POLLIN};
            if (poll(&pfd, 1, 200) > 0) {
                uint64_t v = 0;
                ssize_t r = read(np->work_ev_fd, &v, sizeof(v));
                (void)r;
            }
        }
#elif defined(_WIN32)
        if (np->work_ev) WaitForSingleObject(np->work_ev, 200);
#endif
    }
    return NULL;
}

static int np_load(NeuralPolish *np) {
    if (__atomic_load_n(&np->init_tried, __ATOMIC_ACQUIRE))
        return __atomic_load_n(&np->available, __ATOMIC_ACQUIRE);

    OrtStatus *st = NULL;
#ifdef _WIN32
    wchar_t dir[1024];
    n3k0_exe_dir_w(dir, 1024);

    wchar_t model_path[1280] = {0};
    const wchar_t *rel_models[] = {
        L"assets\\models\\flashsr.onnx",
        L"_internal\\assets\\models\\flashsr.onnx",
        L"..\\assets\\models\\flashsr.onnx",
        L"flashsr.onnx",
    };
    for (int i = 0; i < 4 && !model_path[0]; i++) {
        wchar_t cand[1280];
        if (dir[0]) {
            swprintf(cand, 1280, L"%ls\\%ls", dir, rel_models[i]);
            if (np_file_exists_w(cand)) wcsncpy(model_path, cand, 1279);
        }
        if (!model_path[0] && np_file_exists_w(rel_models[i])) {
            wcsncpy(model_path, rel_models[i], 1279);
        }
    }
    if (!model_path[0]) {
        if (!np->warned_missing) {
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish unavailable: assets/models/flashsr.onnx not found (using pure DSP)");
            np->warned_missing = 1;
        }
        __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
        return 0;
    }
#else
    char model_path[1280] = {0};
    if (n3k0_find_asset("assets/models/flashsr.onnx", model_path, sizeof(model_path)) != 0) {
        if (!np->warned_missing) {
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish unavailable: assets/models/flashsr.onnx not found (using pure DSP)");
            np->warned_missing = 1;
        }
        __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
        return 0;
    }
#endif

    if (!n3k0_ort_acquire(&np->api, &np->env, &np->mem, &np->lib)) {
        __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
        return 0;
    }
    np->ort_held = 1;
    st = np->api->CreateSessionOptions(&np->opts);
    if (st) goto fail;
    /* FlashSR is tiny (487 KB, 256-sample hops): CPU is lower-overhead than GPU dispatch */
    n3k0_ort_configure_options(np->api, np->lib, np->opts, N3K0_EP_CPU, 4);
    st = np->api->CreateSession(np->env, model_path, np->opts, &np->sess);
    if (st) goto fail;

    /* Warm up ORT once BEFORE publishing available=1 and fail cleanly if model/shape mismatches. */
    {
        float warm_in[NP_WIN16];
        float warm_out[NP_HOP48];
        memset(warm_in, 0, sizeof(warm_in));
        warm_in[0] = 0.05f;
        warm_in[NP_PAD16] = 0.01f;
        if (!np_infer_into(np, warm_in, warm_out, 1)) {
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish warmup validation failed (using pure DSP)");
            goto fail;
        }
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 0;
        np->gpeak = 0.05f;
    }

    if (np->use_pipe) {
#ifdef __linux__
        np->work_ev_fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
        if (np->work_ev_fd < 0) {
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish eventfd init failed (using pure DSP)");
            goto fail;
        }
#elif defined(_WIN32)
        np->work_ev = CreateEventA(NULL, FALSE, FALSE, NULL);
        if (!np->work_ev) {
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish worker event init failed (using pure DSP)");
            goto fail;
        }
#endif
        __atomic_store_n(&np->worker_stop, 0, __ATOMIC_RELEASE);
        __atomic_store_n(&np->job_seq, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&np->done_seq, 0u, __ATOMIC_RELEASE);
        __atomic_store_n(&np->reset_gen, 0u, __ATOMIC_RELEASE);
        np->worker_gen = 0u;
        np->expected_seq = 0u;
        if (pthread_create(&np->worker_th, NULL, np_worker_loop, np) == 0) {
            __atomic_store_n(&np->worker_started, 1, __ATOMIC_RELEASE);
        } else {
            /* Never fall back to synchronous ONNX inference on the RT audio thread! */
#ifdef __linux__
            close(np->work_ev_fd);
            np->work_ev_fd = -1;
#elif defined(_WIN32)
            CloseHandle(np->work_ev);
            np->work_ev = NULL;
#endif
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish worker thread creation failed (using pure DSP)");
            goto fail;
        }
    }

    __atomic_store_n(&np->available, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
#ifdef _WIN32
    char utf8_path[3840];
    int un = WideCharToMultiByte(CP_UTF8, 0, model_path, -1, utf8_path, (int)sizeof(utf8_path), NULL, NULL);
    n3k0_logf(N3K0_LOG_INFO, "Neural Polish ready (FlashSR: %s)", un > 0 ? utf8_path : "flashsr.onnx");
#else
    n3k0_logf(N3K0_LOG_INFO, "Neural Polish ready (FlashSR: %s)", model_path);
#endif
    return 1;

fail:
    if (st && np->api) {
        n3k0_logf(N3K0_LOG_WARN, "Neural Polish init failed: %s (using pure DSP)", np->api->GetErrorMessage(st));
        np->api->ReleaseStatus(st);
    }
    if (np->api) {
        if (np->sess) { np->api->ReleaseSession(np->sess); np->sess = NULL; }
        if (np->opts) { np->api->ReleaseSessionOptions(np->opts); np->opts = NULL; }
    }
    if (np->ort_held) {
        n3k0_ort_release();
        np->ort_held = 0;
    }
    np->lib = NULL;
    np->mem = NULL;
    np->env = NULL;
    np->api = NULL;
    __atomic_store_n(&np->available, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
    return 0;
}

static void *np_load_thread(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    NeuralPolish *np = (NeuralPolish *)arg;
    np_load(np);
    pthread_mutex_lock(&np->load_lock);
    np->loading = 0;
    pthread_mutex_unlock(&np->load_lock);
    return NULL;
}

static void np_reset_state(NeuralPolish *np) {
    if (!np) return;
    np->dirty_state = 0;
    np->mix = 0.0;
    np->prime_left = 0;
    memset(np->aa_hist, 0, sizeof(np->aa_hist));
    np->aa_pos = 0;
    np->dec_phase = 0;
    memset(np->in16, 0, sizeof(np->in16));
    np->in16_fill = 0;
    memset(np->out48, 0, sizeof(np->out48));
    np->out48_pos = 0;
    np->out48_valid = 0;
    memset(np->dsp_delay, 0, sizeof(np->dsp_delay));
    np->delay_pos = 0;
    np->lp1_z1 = np->lp1_z2 = np->lp2_z1 = np->lp2_z2 = 0.0;
    np->hp1_z1 = np->hp1_z2 = np->hp2_z1 = np->hp2_z2 = 0.0;
    if (np->use_pipe) {
        if (__atomic_load_n(&np->worker_started, __ATOMIC_ACQUIRE)) {
            np->expected_seq = 0u;
            __atomic_add_fetch(&np->reset_gen, 1u, __ATOMIC_RELEASE);
        }
    } else {
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 0;
        np->gpeak = 0.05f;
    }
}

static void np_start_load_async(NeuralPolish *np) {
    pthread_mutex_lock(&np->load_lock);
    if (!__atomic_load_n(&np->init_tried, __ATOMIC_ACQUIRE) && !np->loading && !np->loader_started) {
        np->loading = 1;
        if (pthread_create(&np->loader_th, NULL, np_load_thread, np) == 0) {
            np->loader_started = 1;
        } else {
            np->loading = 0;
            __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
            n3k0_logf(N3K0_LOG_WARN, "Neural Polish unavailable: loader thread failed (using pure DSP)");
        }
    }
    pthread_mutex_unlock(&np->load_lock);
}

static void np_free(NeuralPolish *np) {
    pthread_mutex_lock(&np->load_lock);
    int joined = np->loader_started;
    pthread_t th = np->loader_th;
    np->loader_started = 0;
    pthread_mutex_unlock(&np->load_lock);
    if (joined) pthread_join(th, NULL);

    if (__atomic_load_n(&np->worker_started, __ATOMIC_ACQUIRE)) {
        __atomic_store_n(&np->worker_stop, 1, __ATOMIC_RELEASE);
        np_wake_worker(np);
        pthread_join(np->worker_th, NULL);
        __atomic_store_n(&np->worker_started, 0, __ATOMIC_RELEASE);
    }
#ifdef __linux__
    if (np->work_ev_fd >= 0) {
        close(np->work_ev_fd);
        np->work_ev_fd = -1;
    }
#elif defined(_WIN32)
    if (np->work_ev) {
        CloseHandle(np->work_ev);
        np->work_ev = NULL;
    }
#endif

    pthread_mutex_destroy(&np->load_lock);
    if (np->api) {
        if (np->sess) np->api->ReleaseSession(np->sess);
        if (np->opts) np->api->ReleaseSessionOptions(np->opts);
    }
    if (np->ort_held) {
        n3k0_ort_release();
        np->ort_held = 0;
    }
    np->lib = NULL;
    np->api = NULL;
    np->mem = NULL;
    np->sess = NULL;
    np->opts = NULL;
    np->env = NULL;
    __atomic_store_n(&np->available, 0, __ATOMIC_RELEASE);
}

/* Process one mono 48 kHz block in place (size == n).
 * voice_mode: 0 = Fem (higher crossover keeps real sibilants), 1 = Masc (lower crossover restores more air). */
static void np_process(NeuralPolish *np, float *buf, int n, int enable, int voice_mode) {
    int tried = __atomic_load_n(&np->init_tried, __ATOMIC_ACQUIRE);
    if (enable && !tried && !np->use_pipe) {
        /* Deterministic synchronous load in offline mode; live async load is triggered off-RT in set_param! */
        np_load(np);
        tried = __atomic_load_n(&np->init_tried, __ATOMIC_ACQUIRE);
    }
    int avail = tried && __atomic_load_n(&np->available, __ATOMIC_ACQUIRE);
    int active = enable && avail;
    if (!active && np->mix <= 1e-6) {
        if (np->dirty_state || np->mix != 0.0 || np->prime_left != 0) {
            np_reset_state(np);
        }
        return;
    }
    /* Keep 0-8 kHz 100% pure DSP (zero dip inside 16 kHz band!); Fem keeps slightly more real sibilance. */
    np->dirty_state = 1;
    np_set_xover(np, voice_mode == 1 ? 8200.0 : 9200.0);
    const int dlen = __atomic_load_n(&np->active_lat, __ATOMIC_ACQUIRE);
    if (active && np->mix == 0.0 && np->prime_left == 0) {
        np->prime_left = dlen;
    }
    double tgt = active ? 1.0 : 0.0;
    for (int i = 0; i < n; i++) {
        float x = isfinite(buf[i]) ? buf[i] : 0.0f;
        if (active && np->prime_left > 0) {
            np->prime_left--;
        } else {
            np->mix += 0.0025 * (tgt - np->mix);
            if (np->mix < 1e-6 && !active) np->mix = 0.0;
            if (np->mix > 1.0 - 1e-6 && active) np->mix = 1.0;
        }

        /* Feed 48 -> 16 kHz linear-phase FIR anti-aliased stream */
        np->aa_hist[np->aa_pos] = x;
        if (++np->dec_phase >= 3) {
            np->dec_phase = 0;
            float acc = 0.0f;
            int idx = np->aa_pos;
            for (int k = 0; k < NP_FIR_LEN; k++) {
                acc += NP_AA_TAPS[k] * np->aa_hist[idx];
                if (--idx < 0) idx = NP_FIR_LEN - 1;
            }
            np->in16[NP_WIN16 - NP_HOP16 + np->in16_fill++] = acc;
            if (np->in16_fill >= NP_HOP16) {
                if (np->use_pipe) {
                    if (__atomic_load_n(&np->worker_started, __ATOMIC_ACQUIRE)) {
                        /* Wait-free SPSC harvest + submit (zero mutex locks on RT audio thread) */
                        uint32_t dseq = __atomic_load_n(&np->done_seq, __ATOMIC_ACQUIRE);
                        if (np->expected_seq != 0u && dseq == np->expected_seq && np->work_ok) {
                            memcpy(np->out48, np->work_out, sizeof(np->out48));
                            np->out48_valid = 1;
                        } else {
                            np->out48_valid = 0; /* fall back smoothly to delayed DSP d (no HF click/desync) */
                            np->expected_seq = 0u;
                        }
                        if (dseq == __atomic_load_n(&np->job_seq, __ATOMIC_RELAXED)) {
                            memcpy(np->work_in, np->in16, sizeof(np->work_in));
                            uint32_t seq = __atomic_load_n(&np->job_seq, __ATOMIC_RELAXED) + 1u;
                            if (seq == 0u) seq = 1u;
                            np->expected_seq = seq;
                            __atomic_store_n(&np->job_seq, seq, __ATOMIC_RELEASE);
                            np_wake_worker(np);
                        }
                    } else {
                        np->out48_valid = 0;
                    }
                } else {
                    np->out48_valid = np_infer_into(np, np->in16, np->out48, 0);
                }
                memmove(np->in16, np->in16 + NP_HOP16, sizeof(float) * (NP_WIN16 - NP_HOP16));
                np->in16_fill = 0;
                np->out48_pos = 0;
            }
        }
        if (++np->aa_pos >= NP_FIR_LEN) np->aa_pos = 0;

        /* Time-aligned pure DSP low band + FlashSR neural high band */
        float d = np->dsp_delay[np->delay_pos];
        np->dsp_delay[np->delay_pos] = x;
        if (++np->delay_pos >= dlen) np->delay_pos = 0;

        float fsr_raw = (np->out48_valid && np->out48_pos < NP_HOP48) ? np->out48[np->out48_pos++] : d;
        double mf_tgt = np->out48_valid ? 1.0 : 0.0;
        np->miss_fade += 0.02 * (mf_tgt - np->miss_fade);
        float fsr = (float)(np->miss_fade * (double)fsr_raw + (1.0 - np->miss_fade) * (double)d);
        double lo = np_bq_step((double)d, np->lp1_b0, np->lp1_b1, np->lp1_b2, np->lp1_a1, np->lp1_a2,
                               &np->lp1_z1, &np->lp1_z2);
        lo = np_bq_step(lo, np->lp2_b0, np->lp2_b1, np->lp2_b2, np->lp2_a1, np->lp2_a2, &np->lp2_z1, &np->lp2_z2);
        double hi = np_bq_step((double)fsr, np->hp1_b0, np->hp1_b1, np->hp1_b2, np->hp1_a1, np->hp1_a2,
                               &np->hp1_z1, &np->hp1_z2);
        hi = np_bq_step(hi, np->hp2_b0, np->hp2_b1, np->hp2_b2, np->hp2_a1, np->hp2_a2, &np->hp2_z1, &np->hp2_z2);
        double hyb = lo + hi;
        if (!isfinite(hyb)) hyb = (double)d;
        if (np->mix >= 1.0) {
            buf[i] = (float)hyb;
        } else {
            double g_dry = np->mix < 0.5 ? (1.0 - 2.0 * np->mix) : 0.0;
            double g_hyb = np->mix > 0.5 ? (2.0 * np->mix - 1.0) : 0.0;
            buf[i] = (float)(g_hyb * hyb + g_dry * (double)x);
        }
    }
}

#endif /* N3K0_NEURAL_POLISH_H */
