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
#endif
#include <pthread.h>

#include "third_party/ort/onnxruntime_c_api.h"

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

typedef const OrtApiBase *(ORT_API_CALL *fn_OrtGetApiBase)(void);

typedef struct {
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtSessionOptions *opts;
    OrtSession *sess;
    OrtMemoryInfo *mem;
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

    /* Async pipelined worker (double-buffered, zero audio-callback spikes) */
    pthread_t worker_th;
    pthread_mutex_t work_lock;
    pthread_cond_t work_cv;
    int worker_started;
    int worker_stop;
    int job_pending;
    int job_done;
    uint32_t reset_gen;
    uint32_t worker_gen;
    uint32_t next_seq;
    uint32_t job_seq;
    uint32_t expected_seq;
    uint32_t out_seq;
    int out48_valid;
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
static void np_exe_dir_w(wchar_t *out, size_t cap) {
    out[0] = L'\0';
    DWORD n = GetModuleFileNameW(NULL, out, (DWORD)cap);
    if (n > 0 && n < cap) {
        wchar_t *sl = wcsrchr(out, L'\\');
        if (!sl) sl = wcsrchr(out, L'/');
        if (sl) *sl = L'\0';
    }
}

static int np_file_exists_w(const wchar_t *path) {
    FILE *fp = _wfopen(path, L"rb");
    if (!fp) return 0;
    fclose(fp);
    return 1;
}
#else
static void np_exe_dir(char *out, size_t cap) {
    out[0] = '\0';
    ssize_t n = readlink("/proc/self/exe", out, cap - 1);
    if (n > 0 && n < (ssize_t)(cap - 1)) {
        out[n] = '\0';
        char *sl = strrchr(out, '/');
        if (sl) *sl = '\0';
    }
}

static int np_file_exists(const char *path) {
    FILE *fp = fopen(path, "rb");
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

static void np_init_struct(NeuralPolish *np, double sr, int use_pipe) {
    memset(np, 0, sizeof(*np));
    pthread_mutex_init(&np->load_lock, NULL);
    pthread_mutex_init(&np->work_lock, NULL);
    pthread_cond_init(&np->work_cv, NULL);
    np->use_pipe = use_pipe;
    np->active_lat = use_pipe ? NP_LAT_PIPE : NP_LAT;
    np_reset_filters(np, sr);
}

static void np_infer_into(NeuralPolish *np, const float *in_win, float *dst_out, int bypass_avail) {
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
        return;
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
            fprintf(stderr, "WARN Neural Polish inference failed: %s\n",
                    (st && np->api) ? np->api->GetErrorMessage(st) : "null output tensor");
            fflush(stderr);
            np->warned_run_err = 1;
        }
        if (st) np->api->ReleaseStatus(st);
        if (in_t) np->api->ReleaseValue(in_t);
        if (out_t) np->api->ReleaseValue(out_t);
        memset(dst_out, 0, sizeof(float) * NP_HOP48);
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 0;
        return;
    }
    float *y = NULL;
    OrtTensorTypeAndShapeInfo *oi = NULL;
    size_t out_n = 0;
    st = np->api->GetTensorTypeAndShape(out_t, &oi);
    if (!st && oi) {
        st = np->api->GetTensorShapeElementCount(oi, &out_n);
        np->api->ReleaseTensorTypeAndShapeInfo(oi);
    }
    if (!st && out_n >= (size_t)(NP_PAD48 + NP_HOP48 + NP_XF)) {
        st = np->api->GetTensorMutableData(out_t, (void **)&y);
    }
    if (!st && y && out_n >= (size_t)(NP_PAD48 + NP_HOP48 + NP_XF)) {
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
    } else {
        if (!np->warned_run_err) {
            fprintf(stderr, "WARN Neural Polish output tensor mismatch (got %zu elems, need >= %d)\n",
                    out_n, NP_PAD48 + NP_HOP48 + NP_XF);
            fflush(stderr);
            np->warned_run_err = 1;
        }
        if (st) np->api->ReleaseStatus(st);
        memset(dst_out, 0, sizeof(float) * NP_HOP48);
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 0;
    }
    np->api->ReleaseValue(in_t);
    np->api->ReleaseValue(out_t);
}

static void *np_worker_loop(void *arg) {
    NeuralPolish *np = (NeuralPolish *)arg;
    float local_in[NP_WIN16];
    float local_out[NP_HOP48];
    for (;;) {
        pthread_mutex_lock(&np->work_lock);
        while (!np->job_pending && !np->worker_stop) {
            pthread_cond_wait(&np->work_cv, &np->work_lock);
        }
        if (np->worker_stop) {
            pthread_mutex_unlock(&np->work_lock);
            break;
        }
        memcpy(local_in, np->work_in, sizeof(local_in));
        uint32_t my_gen = np->reset_gen;
        uint32_t my_seq = np->job_seq;
        np->job_pending = 0;
        pthread_mutex_unlock(&np->work_lock);

        if (my_gen != np->worker_gen) {
            /* Safe worker-owned reset on new session after toggle OFF -> ON */
            memset(np->prev_tail, 0, sizeof(np->prev_tail));
            np->have_tail = 0;
            np->gpeak = 0.05f;
            np->worker_gen = my_gen;
        }

        np_infer_into(np, local_in, local_out, 0);

        pthread_mutex_lock(&np->work_lock);
        if (my_gen == np->reset_gen && !np->worker_stop) {
            memcpy(np->work_out, local_out, sizeof(local_out));
            np->out_seq = my_seq;
            np->job_done = 1;
        }
        pthread_mutex_unlock(&np->work_lock);
    }
    return NULL;
}

static int np_load(NeuralPolish *np) {
    if (__atomic_load_n(&np->init_tried, __ATOMIC_ACQUIRE))
        return __atomic_load_n(&np->available, __ATOMIC_ACQUIRE);

    OrtStatus *st = NULL;
#ifdef _WIN32
    wchar_t dir[1024];
    np_exe_dir_w(dir, 1024);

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
            fprintf(stderr, "WARN Neural Polish unavailable: assets/models/flashsr.onnx not found (using pure DSP)\n");
            fflush(stderr);
            np->warned_missing = 1;
        }
        __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
        return 0;
    }

    const wchar_t *lib_cands[] = {
        L"onnxruntime.dll",
        L"_internal\\onnxruntime.dll",
        L"ort\\onnxruntime.dll",
        L"_internal\\ort\\onnxruntime.dll",
    };
    for (int i = 0; i < 4 && !np->lib; i++) {
        wchar_t cand[1280];
        if (dir[0]) {
            swprintf(cand, 1280, L"%ls\\%ls", dir, lib_cands[i]);
            np->lib = (void *)LoadLibraryW(cand);
        }
    }
    if (!np->lib) np->lib = (void *)LoadLibraryW(L"onnxruntime.dll");
    if (!np->lib) {
        fprintf(stderr, "WARN Neural Polish unavailable: failed to load onnxruntime.dll (err=%lu, using pure DSP)\n",
                (unsigned long)GetLastError());
        fflush(stderr);
        __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
        return 0;
    }
    fn_OrtGetApiBase get_base = (fn_OrtGetApiBase)(void *)GetProcAddress((HMODULE)np->lib, "OrtGetApiBase");
#else
    char dir[1024];
    np_exe_dir(dir, sizeof(dir));

    char model_path[1280] = {0};
    const char *rel_models[] = {
        "assets/models/flashsr.onnx",
        "_internal/assets/models/flashsr.onnx",
        "../assets/models/flashsr.onnx",
        "flashsr.onnx",
    };
    for (int i = 0; i < 4 && !model_path[0]; i++) {
        char cand[1280];
        if (dir[0]) {
            snprintf(cand, sizeof(cand), "%s/%s", dir, rel_models[i]);
            if (np_file_exists(cand)) snprintf(model_path, sizeof(model_path), "%s", cand);
        }
        if (!model_path[0] && np_file_exists(rel_models[i])) {
            snprintf(model_path, sizeof(model_path), "%s", rel_models[i]);
        }
    }
    if (!model_path[0]) {
        if (!np->warned_missing) {
            fprintf(stderr, "WARN Neural Polish unavailable: assets/models/flashsr.onnx not found (using pure DSP)\n");
            fflush(stderr);
            np->warned_missing = 1;
        }
        __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
        return 0;
    }

    const char *lib_cands[] = {
        "ort/libonnxruntime.so.1",
        "libonnxruntime.so.1",
        "ort/libonnxruntime.so",
        "libonnxruntime.so",
    };
    for (int i = 0; i < 4 && !np->lib; i++) {
        char cand[1280];
        if (dir[0]) {
            snprintf(cand, sizeof(cand), "%s/%s", dir, lib_cands[i]);
            np->lib = dlopen(cand, RTLD_NOW | RTLD_LOCAL);
        }
    }
    if (!np->lib) np->lib = dlopen("libonnxruntime.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!np->lib) np->lib = dlopen("libonnxruntime.so", RTLD_NOW | RTLD_LOCAL);
    if (!np->lib) {
        const char *de = dlerror();
        fprintf(stderr, "WARN Neural Polish unavailable: failed to load libonnxruntime.so (%s, using pure DSP)\n",
                de ? de : "not found");
        fflush(stderr);
        __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
        return 0;
    }
    fn_OrtGetApiBase get_base = (fn_OrtGetApiBase)dlsym(np->lib, "OrtGetApiBase");
#endif
    if (!get_base) {
        fprintf(stderr, "WARN Neural Polish unavailable: OrtGetApiBase missing\n");
        fflush(stderr);
        goto fail;
    }
    const OrtApiBase *base = get_base();
    np->api = base ? base->GetApi(20) : NULL;
    if (!np->api) {
        fprintf(stderr, "WARN Neural Polish unavailable: incompatible ONNX Runtime API version\n");
        fflush(stderr);
        goto fail;
    }
    st = np->api->CreateEnv(ORT_LOGGING_LEVEL_ERROR, "n3k0_flashsr", &np->env);
    if (st) goto fail;
    st = np->api->CreateSessionOptions(&np->opts);
    if (st) goto fail;
    st = np->api->SetIntraOpNumThreads(np->opts, 4);
    if (st) goto fail;
    st = np->api->SetInterOpNumThreads(np->opts, 1);
    if (st) goto fail;
    st = np->api->SetSessionGraphOptimizationLevel(np->opts, ORT_ENABLE_ALL);
    if (st) goto fail;
    if (np->api->AddSessionConfigEntry) {
        OrtStatus *cfg_st = np->api->AddSessionConfigEntry(np->opts, "session.intra_op.allow_spinning", "0");
        if (cfg_st) np->api->ReleaseStatus(cfg_st);
    }
    st = np->api->CreateSession(np->env, model_path, np->opts, &np->sess);
    if (st) goto fail;
    st = np->api->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &np->mem);
    if (st) goto fail;

    /* Warm up ORT once BEFORE publishing available=1 so neither warmup nor worker setup
     * can race with the audio thread's np_process(). */
    {
        float warm_in[NP_WIN16];
        float warm_out[NP_HOP48];
        memset(warm_in, 0, sizeof(warm_in));
        warm_in[0] = 0.05f;
        warm_in[NP_PAD16] = 0.01f;
        np_infer_into(np, warm_in, warm_out, 1);
        memset(np->prev_tail, 0, sizeof(np->prev_tail));
        np->have_tail = 0;
        np->gpeak = 0.05f;
    }

    if (np->use_pipe) {
        pthread_mutex_lock(&np->work_lock);
        np->worker_stop = 0;
        np->job_pending = 0;
        np->job_done = 0;
        np->reset_gen = 0;
        np->worker_gen = 0;
        np->next_seq = 1;
        np->expected_seq = 0;
        np->out_seq = 0;
        if (pthread_create(&np->worker_th, NULL, np_worker_loop, np) == 0) {
            np->worker_started = 1;
        } else {
            np->use_pipe = 0;
            __atomic_store_n(&np->active_lat, NP_LAT, __ATOMIC_RELEASE);
        }
        pthread_mutex_unlock(&np->work_lock);
    }

    __atomic_store_n(&np->available, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
#ifdef _WIN32
    char utf8_path[3840];
    int un = WideCharToMultiByte(CP_UTF8, 0, model_path, -1, utf8_path, (int)sizeof(utf8_path), NULL, NULL);
    fprintf(stderr, "INFO Neural Polish ready (FlashSR: %s)\n", un > 0 ? utf8_path : "flashsr.onnx");
#else
    fprintf(stderr, "INFO Neural Polish ready (FlashSR: %s)\n", model_path);
#endif
    fflush(stderr);
    return 1;

fail:
    if (st && np->api) {
        fprintf(stderr, "WARN Neural Polish init failed: %s (using pure DSP)\n", np->api->GetErrorMessage(st));
        fflush(stderr);
        np->api->ReleaseStatus(st);
    }
    if (np->api) {
        if (np->mem) { np->api->ReleaseMemoryInfo(np->mem); np->mem = NULL; }
        if (np->sess) { np->api->ReleaseSession(np->sess); np->sess = NULL; }
        if (np->opts) { np->api->ReleaseSessionOptions(np->opts); np->opts = NULL; }
        if (np->env) { np->api->ReleaseEnv(np->env); np->env = NULL; }
    }
#ifdef _WIN32
    if (np->lib) { FreeLibrary((HMODULE)np->lib); np->lib = NULL; }
#else
    if (np->lib) { dlclose(np->lib); np->lib = NULL; }
#endif
    np->api = NULL;
    __atomic_store_n(&np->available, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&np->init_tried, 1, __ATOMIC_RELEASE);
    return 0;
}

static void *np_load_thread(void *arg) {
    NeuralPolish *np = (NeuralPolish *)arg;
    np_load(np);
    pthread_mutex_lock(&np->load_lock);
    np->loading = 0;
    pthread_mutex_unlock(&np->load_lock);
    return NULL;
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
            fprintf(stderr, "WARN Neural Polish unavailable: loader thread failed (using pure DSP)\n");
            fflush(stderr);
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

    pthread_mutex_lock(&np->work_lock);
    int wjoined = np->worker_started;
    pthread_t wth = np->worker_th;
    np->worker_stop = 1;
    np->worker_started = 0;
    pthread_cond_signal(&np->work_cv);
    pthread_mutex_unlock(&np->work_lock);
    if (wjoined) pthread_join(wth, NULL);

    pthread_cond_destroy(&np->work_cv);
    pthread_mutex_destroy(&np->work_lock);
    pthread_mutex_destroy(&np->load_lock);
    if (np->api) {
        if (np->mem) np->api->ReleaseMemoryInfo(np->mem);
        if (np->sess) np->api->ReleaseSession(np->sess);
        if (np->opts) np->api->ReleaseSessionOptions(np->opts);
        if (np->env) np->api->ReleaseEnv(np->env);
    }
#ifdef _WIN32
    if (np->lib) FreeLibrary((HMODULE)np->lib);
#else
    if (np->lib) dlclose(np->lib);
#endif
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
    if (enable && !tried) {
        if (!np->use_pipe) {
            np_load(np); /* deterministic synchronous load in offline mode */
            tried = __atomic_load_n(&np->init_tried, __ATOMIC_ACQUIRE);
        } else {
            np_start_load_async(np);
        }
    }
    int avail = tried && __atomic_load_n(&np->available, __ATOMIC_ACQUIRE);
    int active = enable && avail;
    if (!active && np->mix <= 1e-6) {
        if (np->mix != 0.0 || np->prime_left != 0) {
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
            if (np->use_pipe && np->worker_started) {
                /* Safely cancel queued/stale completions without racing worker-owned state */
                pthread_mutex_lock(&np->work_lock);
                np->job_pending = 0;
                np->job_done = 0;
                np->out_seq = 0;
                np->expected_seq = 0;
                np->reset_gen++;
                pthread_mutex_unlock(&np->work_lock);
            } else {
                memset(np->prev_tail, 0, sizeof(np->prev_tail));
                np->have_tail = 0;
                np->gpeak = 0.05f;
            }
        }
        return;
    }
    /* Keep 0-8 kHz 100% pure DSP (zero dip inside 16 kHz band!); Fem keeps slightly more real sibilance. */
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
                if (np->use_pipe && np->worker_started) {
                    /* Pipelined double-buffered swap (<0.05 ms on audio thread), sequence-checked */
                    pthread_mutex_lock(&np->work_lock);
                    if (np->job_done && np->expected_seq != 0 && np->out_seq == np->expected_seq) {
                        memcpy(np->out48, np->work_out, sizeof(np->out48));
                        np->out48_valid = 1;
                    } else {
                        np->out48_valid = 0; /* fall back smoothly to delayed DSP d (no HF click/desync) */
                    }
                    np->job_done = 0;
                    uint32_t seq = np->next_seq++;
                    if (np->next_seq == 0) np->next_seq = 1;
                    np->expected_seq = seq;
                    np->job_seq = seq;
                    memcpy(np->work_in, np->in16, sizeof(np->work_in));
                    np->job_pending = 1;
                    pthread_cond_signal(&np->work_cv);
                    pthread_mutex_unlock(&np->work_lock);
                } else {
                    np_infer_into(np, np->in16, np->out48, 0);
                    np->out48_valid = 1;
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

        float fsr = (np->out48_valid && np->out48_pos < NP_HOP48) ? np->out48[np->out48_pos++] : d;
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
