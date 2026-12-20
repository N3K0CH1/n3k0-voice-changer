/* ------------------------------------------------------------------ */
/* RVC v2 ONNX Persona / Neural Voice Conversion Engine (Pure C + ORT) */
/* Zero PyTorch dependency. Dynamically loads standard RVC v2 models:  */
/*   1. ContentVec (vec-768-layer-12.onnx or vec-256-layer-9.onnx)     */
/*   2. Optional FCPE pitch extractor (fcpe.onnx, MIT); falls back to  */
/*      the engine's built-in Viterbi NCCF pitch tracker when absent.  */
/*   3. Any standard RVC v2 voice generator (.onnx, 32/40/48 kHz)      */
/*   4. Optional feature index (.npy float32/float16, cosine top-8)    */
/*                                                                     */
/* Streaming architecture (v2.0.0 audited):                            */
/*   - 48 -> 16 kHz linear-phase Kaiser FIR anti-aliased decimation    */
/*   - Fixed 20 ms-aligned context window (480 ms left + chunk + 60 ms */
/*     right lookahead) + rolling phase-coherent flow noise (scale 0.3)*/
/*   - Precomputed polyphase 16-tap Blackman-sinc active-slice-only    */
/*     resampler (6-phase 40k->48k, 3-phase 32k->48k, 1:1 48k)         */
/*   - SOLA (20 ms fade, +/-5 ms cross-correlation search) stitching   */
/*   - Persistent non-blocking async manager + worker threads in live  */
/*     mode (audio thread NEVER calls pthread_join or state_lock!)     */
/*   - Strict FP32/mono shape validation, GPU->CPU auto fallback,      */
/*     soft 4 ms underrun fade, primed-before-mix clickless crossfade  */
/* ------------------------------------------------------------------ */
#ifndef N3K0_RVC_ENGINE_H
#define N3K0_RVC_ENGINE_H

#include <ctype.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifdef _WIN32
#include <windows.h>
#endif
#include <pthread.h>

#include "ort_shared.h"

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

#define RVC_SR_IN 16000
#define RVC_SR_OUT 48000
#define RVC_CTX_LEFT_MS 480
#define RVC_CTX_RIGHT_MS 60
#define RVC_MIN_CHUNK_MS 80
#define RVC_MAX_CHUNK_MS 240
#define RVC_MAX_WIN_MS (RVC_CTX_LEFT_MS + RVC_MAX_CHUNK_MS + RVC_CTX_RIGHT_MS) /* 780 ms */
#define RVC_MAX_IN16 ((RVC_MAX_WIN_MS * RVC_SR_IN) / 1000)                     /* 12480 */
#define RVC_MAX_FRAMES 128                                                     /* >= 78 */
#define RVC_MAX_DIM 768
#define RVC_MAX_CHUNK48 ((RVC_MAX_CHUNK_MS * RVC_SR_OUT) / 1000)               /* 11520 */
#define RVC_SOLA_LEN 960                                                       /* 20 ms @ 48 kHz */
#define RVC_SOLA_HALF 240                                                      /* +/- 5 ms search */
#define RVC_SOLA_SEARCH (2 * RVC_SOLA_HALF)                                    /* 480 */
#define RVC_SLICE48_CAP (RVC_MAX_CHUNK48 + RVC_SOLA_LEN + RVC_SOLA_SEARCH + 64)
#define RVC_FIR_LEN 31
#define RVC_OUT_CAP 32768
#define RVC_OUT_MASK (RVC_OUT_CAP - 1)
#define RVC_F0_RING 256                                                        /* 2.56 s @ 100 Hz */
#define RVC_INDEX_MAX_ROWS 65536
#define RVC_FCPE_BINS 360
#define RVC_CVEC_OFFSET48 600 /* ~12.5 ms unpadded ContentVec CNN center offset @ 48 kHz */

static const float RVC_AA_TAPS[RVC_FIR_LEN] = {
    0.00077958f,  0.00097360f, -0.00091058f, -0.00452343f, -0.00583200f,  0.00000000f,
    0.01188009f,  0.01917431f,  0.00842730f, -0.02153792f, -0.04939346f, -0.03983250f,
    0.02998303f,  0.14555339f,  0.25515245f,  0.30021226f,  0.25515245f,  0.14555339f,
    0.02998303f, -0.03983250f, -0.04939346f, -0.02153792f,  0.00842730f,  0.01917431f,
    0.01188009f,  0.00000000f, -0.00583200f, -0.00452343f, -0.00091058f,  0.00097360f,
    0.00077958f,
};

/* Precomputed polyphase 16-tap Blackman-sinc tables (6 phases for 40k->48k, 3 phases for 32k->48k) */
static float g_rvc_sinc40[6][16];
static float g_rvc_sinc32[3][16];
static int g_rvc_sinc_ready = 0;

static void rvc_init_resampler_tables(void) {
    if (g_rvc_sinc_ready) return;
    const int half = 7;
    for (int ph = 0; ph < 6; ph++) {
        double frac = (double)((ph * 5) % 6) / 6.0;
        double sum = 0.0;
        for (int k = 0; k < 16; k++) {
            double x = (double)(k - half) - frac;
            double sc = fabs(x) < 1e-8 ? 1.0 : sin(M_PI * x) / (M_PI * x);
            double u = 0.5 + x / 16.0;
            double w = (u <= 0.0 || u >= 1.0) ? 0.0 : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
            g_rvc_sinc40[ph][k] = (float)(sc * w);
            sum += sc * w;
        }
        if (fabs(sum) > 1e-9)
            for (int k = 0; k < 16; k++) g_rvc_sinc40[ph][k] = (float)(g_rvc_sinc40[ph][k] / sum);
    }
    for (int ph = 0; ph < 3; ph++) {
        double frac = (double)((ph * 2) % 3) / 3.0;
        double sum = 0.0;
        for (int k = 0; k < 16; k++) {
            double x = (double)(k - half) - frac;
            double sc = fabs(x) < 1e-8 ? 1.0 : sin(M_PI * x) / (M_PI * x);
            double u = 0.5 + x / 16.0;
            double w = (u <= 0.0 || u >= 1.0) ? 0.0 : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
            g_rvc_sinc32[ph][k] = (float)(sc * w);
            sum += sc * w;
        }
        if (fabs(sum) > 1e-9)
            for (int k = 0; k < 16; k++) g_rvc_sinc32[ph][k] = (float)(g_rvc_sinc32[ph][k] / sum);
    }
    g_rvc_sinc_ready = 1;
}

typedef struct {
    int enable;
    double pitch_st;     /* -24 .. +24 semitones */
    double protect;      /* 0.0 .. 0.5 unvoiced consonant protect */
    double index_rate;   /* 0.0 .. 1.0 feature index retrieval blend */
    double rms_mix;      /* 0.0 .. 1.0 input/output loudness envelope mix (default 0.25) */
    int chunk_ms;        /* 80, 120, 160, 200, 240 ms */
    int ep_pref;         /* N3K0_EP_AUTO / CPU / GPU */
    int sid;             /* speaker ID (0..63) */
    int auto_pitch;      /* 1 = compute shift from speaker f0_est -> target_hz */
    double target_hz;    /* used when auto_pitch == 1 */
    double speaker_f0;   /* current speaker learned f0_est (Hz, 0 if unknown) */
    int low_latency;     /* 1 = PSOLA lag=2 (shorter Viterbi fallback lag) */
} RvcCtl;

typedef struct {
    /* Shared ORT handles */
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtMemoryInfo *mem;
    int ort_held;

    /* Sessions & discovered tensor schemas */
    OrtSessionOptions *vec_opts;
    OrtSession *vec_sess;
    char vec_in_name[64];
    char vec_out_name[64];
    int vec_in_rank;     /* 2: [1, N], 3: [1, 1, N] */
    int vec_dim;         /* 768 (v2) or 256 (v1) */

    OrtSessionOptions *fcpe_opts;
    OrtSession *fcpe_sess;
    char fcpe_in_name[64];
    char fcpe_out_name[64];
    int has_fcpe;
    int fcpe_fail_cnt;

    OrtSessionOptions *rvc_opts;
    OrtSession *rvc_sess;
    char rvc_in_phone[64];
    char rvc_in_plen[64];
    char rvc_in_pitch[64];
    char rvc_in_pitchf[64];
    char rvc_in_ds[64];
    char rvc_in_rnd[64];
    char rvc_out_audio[64];
    int rvc_has_f0;
    int rvc_has_rnd;
    int rvc_rnd_ch;      /* typically 192 */
    int rvc_sr;          /* 32000, 40000, or 48000 */
    int rvc_ep_active;   /* N3K0_EP_ACTIVE_* */

    /* Optional feature index (.npy) */
    float *idx_raw;      /* [idx_rows * idx_dim] */
    float *idx_norm;     /* L2-normalized rows for fast cosine dot */
    int idx_rows;
    int idx_dim;

    /* FCPE cents lookup */
    double fcpe_cents[RVC_FCPE_BINS];

    /* Atomic telemetry / state published to audio & meter threads */
    pthread_mutex_t state_lock;
    int ready;           /* atomic: 1 when voice + contentvec loaded */
    int failed;          /* atomic: 1 when last load failed */
    int loading;         /* atomic: 1 while ctrl thread is loading */
    int ep_active_pub;   /* atomic: N3K0_EP_ACTIVE_* */
    int sr_pub;          /* atomic: 32000/40000/48000 */
    int last_ms_x10;     /* atomic: last active inference time * 10 (0.1 ms) */
    uint32_t load_gen;   /* atomic: incremented on each completed model load */
    uint32_t seen_load_gen; /* audio-thread: resets streaming buffers on hot-swap */
    int use_async;       /* 1 = live worker + ctrl threads, 0 = synchronous (--offline) */

    /* Persistent async control manager thread (audio thread NEVER calls pthread_join or state_lock) */
    pthread_t ctrl_th;
    pthread_mutex_t ctrl_lock;
    pthread_cond_t ctrl_cv;
    int ctrl_started;
    int ctrl_stop;
    int ctrl_cmd;        /* 0=none, 1=load, 2=unload */
    char req_voice[1024];
    char req_vec[1024];
    char req_fcpe[1024];
    char req_index[1024];
    int req_ep;

    /* Persistent inference worker thread */
    pthread_t work_th;
    pthread_mutex_t work_lock;
    pthread_cond_t work_cv;
    int work_started;
    int work_stop;
    int job_pending;
    int job_ready;
    uint32_t reset_gen;
    uint32_t worker_gen;

    /* Job buffers (audio -> worker -> audio) */
    float job_in16[RVC_MAX_IN16];
    float job_f0[RVC_MAX_FRAMES];
    int job_n16;
    int job_chunk_ms;
    RvcCtl job_ctl;
    float done_out48[RVC_MAX_CHUNK48];
    int done_n48;

    /* Worker-owned scratch & SOLA state */
    float *w_feats;      /* [RVC_MAX_FRAMES * RVC_MAX_DIM] */
    float *w_rnd;        /* [512 * RVC_MAX_FRAMES] rolling phase-coherent flow noise */
    int w_rnd_valid;
    float *w_slice48;    /* [RVC_SLICE48_CAP] resampled active slice only */
    float sola_tail[RVC_SOLA_LEN];
    int have_sola;
    uint32_t rng;
    int warned_run;

    /* Audio-thread streaming state (48 -> 16 kHz FIR + rolling history + output ring) */
    float aa_hist[RVC_FIR_LEN];
    int aa_pos;
    int dec_phase;
    float hist16[RVC_MAX_IN16];
    int hop_fill16;
    int f0_sub16;
    float f0_ring[RVC_F0_RING];
    int f0_wpos;

    float out_ring[RVC_OUT_CAP];
    unsigned out_rpos;
    unsigned out_count;
    int active_chunk_ms;
    int pending_chunk_ms; /* smooth fade-out -> reset -> fade-in on live chunk_ms change */
    int primed;
    double mix;          /* smooth 0..1 enable crossfade */
    double underrun_env; /* 0..1 soft 4 ms fade on rare underrun/recovery */
    float last_rv;
    int latency_samples; /* reported total latency in 48 kHz samples */
} RvcEngine;

static double rvc_now_ms(void) {
#ifdef _WIN32
    static LARGE_INTEGER freq = {0};
    LARGE_INTEGER now;
    if (freq.QuadPart == 0) QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&now);
    return freq.QuadPart > 0 ? (1000.0 * (double)now.QuadPart / (double)freq.QuadPart) : 0.0;
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return 1000.0 * (double)ts.tv_sec + (double)ts.tv_nsec * 1e-6;
#endif
}

static int rvc_quantize_chunk_ms(int ms) {
    if (ms < RVC_MIN_CHUNK_MS) ms = RVC_MIN_CHUNK_MS;
    if (ms > RVC_MAX_CHUNK_MS) ms = RVC_MAX_CHUNK_MS;
    /* Round to exact multiple of 20 ms so ContentVec 20 ms framing has zero phase drift */
    ms = ((ms + 10) / 20) * 20;
    if (ms < RVC_MIN_CHUNK_MS) ms = RVC_MIN_CHUNK_MS;
    if (ms > RVC_MAX_CHUNK_MS) ms = RVC_MAX_CHUNK_MS;
    return ms;
}

static float rvc_randn(uint32_t *st) {
    uint32_t s = *st ? *st : 0x6C078965u;
    s ^= s << 13; s ^= s >> 17; s ^= s << 5;
    double u1 = ((double)(s >> 8) + 1.0) / 16777217.0;
    s ^= s << 13; s ^= s >> 17; s ^= s << 5;
    double u2 = ((double)(s >> 8)) / 16777216.0;
    *st = s;
    return (float)(sqrt(-2.0 * log(u1)) * cos(2.0 * M_PI * u2));
}

static float rvc_f16_to_f32(uint16_t h) {
    uint32_t sign = (uint32_t)(h & 0x8000u) << 16;
    uint32_t exp = (h >> 10) & 0x1Fu;
    uint32_t mant = h & 0x03FFu;
    uint32_t f;
    if (exp == 0) {
        if (mant == 0) {
            f = sign;
        } else {
            exp = 1;
            while ((mant & 0x0400u) == 0) {
                mant <<= 1;
                exp--;
            }
            mant &= 0x03FFu;
            f = sign | ((exp + 112u) << 23) | (mant << 13);
        }
    } else if (exp == 31) {
        f = sign | 0x7F800000u | (mant << 13);
    } else {
        f = sign | ((exp + 112u) << 23) | (mant << 13);
    }
    float out;
    memcpy(&out, &f, sizeof(out));
    return out;
}

static void rvc_alloc_free(const OrtApi *api, OrtAllocator *alloc, void *p) {
    if (!api || !alloc || !p) return;
    OrtStatus *st = api->AllocatorFree(alloc, p);
    if (st) api->ReleaseStatus(st);
}

static void rvc_consume_st(const OrtApi *api, OrtStatus *st) {
    if (st && api) api->ReleaseStatus(st);
}

/* Pure-C NumPy .npy loader (v1/v2/v3, C-order, float32 '<f4' or float16 '<f2', exact 2D [N, D]) */
static int rvc_load_npy_index(RvcEngine *r, const char *path, int expect_dim) {
    free(r->idx_raw);  r->idx_raw = NULL;
    free(r->idx_norm); r->idx_norm = NULL;
    r->idx_rows = 0;
    r->idx_dim = 0;
    if (!path || !path[0]) return 0;

    FILE *fp = NULL;
#ifdef _WIN32
    wchar_t wpath[2048];
    if (n3k0_utf8_to_wide(path, wpath, 2048)) fp = _wfopen(wpath, L"rb");
#else
    fp = fopen(path, "rb");
#endif
    if (!fp) {
        fprintf(stderr, "WARN RVC index not found: %s\n", path);
        fflush(stderr);
        return 0;
    }
    unsigned char hdr[12];
    if (fread(hdr, 1, 10, fp) != 10 || memcmp(hdr, "\x93NUMPY", 6) != 0) {
        fclose(fp);
        return 0;
    }
    uint8_t maj = hdr[6];
    uint32_t hlen = 0;
    if (maj == 1) {
        hlen = (uint32_t)hdr[8] | ((uint32_t)hdr[9] << 8);
    } else if (maj == 2 || maj == 3) {
        if (fread(hdr + 10, 1, 2, fp) != 2) { fclose(fp); return 0; }
        hlen = (uint32_t)hdr[8] | ((uint32_t)hdr[9] << 8) | ((uint32_t)hdr[10] << 16) | ((uint32_t)hdr[11] << 24);
    } else {
        fclose(fp);
        return 0;
    }
    if (hlen == 0 || hlen > 65536) { fclose(fp); return 0; }
    char *dict = (char *)malloc(hlen + 1);
    if (!dict || fread(dict, 1, hlen, fp) != hlen) {
        free(dict);
        fclose(fp);
        return 0;
    }
    dict[hlen] = '\0';
    int is_f32 = (strstr(dict, "'<f4'") != NULL || strstr(dict, "\"<f4\"") != NULL);
    int is_f16 = (strstr(dict, "'<f2'") != NULL || strstr(dict, "\"<f2\"") != NULL);
    int c_order = (strstr(dict, "'fortran_order': False") != NULL ||
                   strstr(dict, "\"fortran_order\": False") != NULL ||
                   strstr(dict, "'fortran_order':False") != NULL ||
                   strstr(dict, "\"fortran_order\":False") != NULL);
    long rows = 0, cols = 0;
    const char *sh = strstr(dict, "'shape'");
    if (!sh) sh = strstr(dict, "\"shape\"");
    if (sh) {
        const char *lp = strchr(sh, '(');
        if (lp) {
            char close_ch = '\0';
            if (sscanf(lp + 1, " %ld , %ld %c", &rows, &cols, &close_ch) != 3 || close_ch != ')') {
                rows = cols = 0;
            }
        }
    }
    free(dict);
    if ((!is_f32 && !is_f16) || !c_order || rows <= 0 || cols != expect_dim) {
        fprintf(stderr, "WARN RVC index unsupported format (rows=%ld cols=%ld expect_dim=%d)\n", rows, cols, expect_dim);
        fflush(stderr);
        fclose(fp);
        return 0;
    }
    if (rows > RVC_INDEX_MAX_ROWS) rows = RVC_INDEX_MAX_ROWS;
    size_t elems = (size_t)rows * (size_t)cols;
    float *raw = (float *)malloc(elems * sizeof(float));
    float *norm = (float *)malloc(elems * sizeof(float));
    if (!raw || !norm) {
        free(raw); free(norm); fclose(fp);
        return 0;
    }
    int ok = 1;
    if (is_f32) {
        if (fread(raw, sizeof(float), elems, fp) != elems) ok = 0;
    } else {
        uint16_t *tmp = (uint16_t *)malloc(elems * sizeof(uint16_t));
        if (!tmp || fread(tmp, sizeof(uint16_t), elems, fp) != elems) {
            ok = 0;
        } else {
            for (size_t i = 0; i < elems; i++) raw[i] = rvc_f16_to_f32(tmp[i]);
        }
        free(tmp);
    }
    fclose(fp);
    if (!ok) {
        free(raw); free(norm);
        return 0;
    }
    for (long i = 0; i < rows; i++) {
        float *src = raw + (size_t)i * (size_t)cols;
        float *dst = norm + (size_t)i * (size_t)cols;
        double s = 0.0;
        for (long d = 0; d < cols; d++) {
            if (!isfinite(src[d])) src[d] = 0.0f;
            s += (double)src[d] * (double)src[d];
        }
        float inv = (float)(1.0 / sqrt(s + 1e-12));
        for (long d = 0; d < cols; d++) dst[d] = src[d] * inv;
    }
    r->idx_raw = raw;
    r->idx_norm = norm;
    r->idx_rows = (int)rows;
    r->idx_dim = (int)cols;
    fprintf(stderr, "INFO RVC index loaded: %ld x %ld (%s)\n", rows, cols, path);
    fflush(stderr);
    return 1;
}

static void rvc_release_sessions(RvcEngine *r) {
    if (r->api) {
        if (r->rvc_sess)  { r->api->ReleaseSession(r->rvc_sess); r->rvc_sess = NULL; }
        if (r->rvc_opts)  { r->api->ReleaseSessionOptions(r->rvc_opts); r->rvc_opts = NULL; }
        if (r->fcpe_sess) { r->api->ReleaseSession(r->fcpe_sess); r->fcpe_sess = NULL; }
        if (r->fcpe_opts) { r->api->ReleaseSessionOptions(r->fcpe_opts); r->fcpe_opts = NULL; }
        if (r->vec_sess)  { r->api->ReleaseSession(r->vec_sess); r->vec_sess = NULL; }
        if (r->vec_opts)  { r->api->ReleaseSessionOptions(r->vec_opts); r->vec_opts = NULL; }
    }
    free(r->idx_raw);  r->idx_raw = NULL;
    free(r->idx_norm); r->idx_norm = NULL;
    r->idx_rows = 0;
    r->idx_dim = 0;
    r->has_fcpe = 0;
    r->fcpe_fail_cnt = 0;
    r->rvc_has_f0 = 0;
    r->rvc_has_rnd = 0;
    r->rvc_sr = 40000;
    r->rvc_ep_active = N3K0_EP_ACTIVE_CPU;
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&r->ep_active_pub, N3K0_EP_ACTIVE_CPU, __ATOMIC_RELEASE);
    __atomic_store_n(&r->sr_pub, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&r->last_ms_x10, 0, __ATOMIC_RELEASE);
}

static int rvc_str_ieq(const char *a, const char *b) {
    if (!a || !b) return 0;
    while (*a && *b) {
        if (tolower((unsigned char)*a) != tolower((unsigned char)*b)) return 0;
        a++; b++;
    }
    return *a == '\0' && *b == '\0';
}

/* Validate mono float32 RVC output tensor and return total sample count (0 if invalid). */
static size_t rvc_validate_audio_tensor(const OrtApi *api, const OrtValue *t) {
    OrtTensorTypeAndShapeInfo *oi = NULL;
    OrtStatus *st = api->GetTensorTypeAndShape(t, &oi);
    if (st || !oi) {
        rvc_consume_st(api, st);
        return 0;
    }
    ONNXTensorElementDataType et = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
    size_t nd = 0, out_n = 0;
    int64_t dims[4] = {0};
    int ok = 0;
    st = api->GetTensorElementType(oi, &et);
    if (!st && et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) {
        st = api->GetDimensionsCount(oi, &nd);
        if (!st && nd >= 1 && nd <= 4) {
            st = api->GetDimensions(oi, dims, nd);
            if (!st) {
                /* Verify all non-time dimensions are 1 (reject stereo [1, 2, N] or batch > 1) */
                int mono_ok = 1;
                for (size_t i = 0; i + 1 < nd; i++) {
                    if (dims[i] != 1) mono_ok = 0;
                }
                if (mono_ok && dims[nd - 1] > 0) {
                    st = api->GetTensorShapeElementCount(oi, &out_n);
                    if (!st && out_n == (size_t)dims[nd - 1]) ok = 1;
                }
            }
        }
    }
    rvc_consume_st(api, st);
    api->ReleaseTensorTypeAndShapeInfo(oi);
    return ok ? out_n : 0;
}

/* Inspect ContentVec / FCPE / RVC generator tensor names & shapes dynamically */
static int rvc_inspect_models(RvcEngine *r) {
    const OrtApi *api = r->api;
    OrtAllocator *alloc = NULL;
    OrtStatus *st = api->GetAllocatorWithDefaultOptions(&alloc);
    if (st || !alloc) {
        rvc_consume_st(api, st);
        return 0;
    }

    /* 1. ContentVec input/output */
    char *nm = NULL;
    r->vec_in_name[0] = '\0';
    r->vec_out_name[0] = '\0';
    r->vec_in_rank = 3;
    r->vec_dim = 768;
    if ((st = api->SessionGetInputName(r->vec_sess, 0, alloc, &nm)) == NULL && nm) {
        snprintf(r->vec_in_name, sizeof(r->vec_in_name), "%s", nm);
        rvc_alloc_free(api, alloc, nm);
    } else {
        rvc_consume_st(api, st);
        snprintf(r->vec_in_name, sizeof(r->vec_in_name), "source");
    }
    nm = NULL;
    if ((st = api->SessionGetOutputName(r->vec_sess, 0, alloc, &nm)) == NULL && nm) {
        snprintf(r->vec_out_name, sizeof(r->vec_out_name), "%s", nm);
        rvc_alloc_free(api, alloc, nm);
    } else {
        rvc_consume_st(api, st);
        snprintf(r->vec_out_name, sizeof(r->vec_out_name), "embed");
    }
    OrtTypeInfo *ti = NULL;
    if ((st = api->SessionGetInputTypeInfo(r->vec_sess, 0, &ti)) == NULL && ti) {
        const OrtTensorTypeAndShapeInfo *tsi = NULL;
        OrtStatus *s2 = api->CastTypeInfoToTensorInfo(ti, &tsi);
        if (!s2 && tsi) {
            size_t nd = 0;
            OrtStatus *s3 = api->GetDimensionsCount(tsi, &nd);
            if (!s3 && (nd == 2 || nd == 3)) r->vec_in_rank = (int)nd;
            rvc_consume_st(api, s3);
        }
        rvc_consume_st(api, s2);
        api->ReleaseTypeInfo(ti);
    } else {
        rvc_consume_st(api, st);
    }
    ti = NULL;
    if ((st = api->SessionGetOutputTypeInfo(r->vec_sess, 0, &ti)) == NULL && ti) {
        const OrtTensorTypeAndShapeInfo *tsi = NULL;
        OrtStatus *s2 = api->CastTypeInfoToTensorInfo(ti, &tsi);
        if (!s2 && tsi) {
            size_t nd = 0;
            OrtStatus *s3 = api->GetDimensionsCount(tsi, &nd);
            if (!s3 && nd >= 2 && nd <= 4) {
                int64_t dims[4] = {0};
                OrtStatus *s4 = api->GetDimensions(tsi, dims, nd);
                if (!s4 && dims[nd - 1] > 0 && dims[nd - 1] <= RVC_MAX_DIM) r->vec_dim = (int)dims[nd - 1];
                rvc_consume_st(api, s4);
            }
            rvc_consume_st(api, s3);
        }
        rvc_consume_st(api, s2);
        api->ReleaseTypeInfo(ti);
    } else {
        rvc_consume_st(api, st);
    }

    /* 1b. Warmup ContentVec (100 ms = 1600 samples) to verify EP compatibility & resolve dynamic vec_dim */
    {
        float dummy_wav[1600];
        memset(dummy_wav, 0, sizeof(dummy_wav));
        int64_t sh2[2] = {1, 1600}, sh3[3] = {1, 1, 1600};
        OrtValue *vin = NULL, *vout = NULL;
        st = api->CreateTensorWithDataAsOrtValue(
            r->mem, dummy_wav, sizeof(dummy_wav),
            r->vec_in_rank == 3 ? sh3 : sh2, (size_t)(r->vec_in_rank == 3 ? 3 : 2),
            ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &vin);
        const char *vin_nm[1] = {r->vec_in_name};
        const char *vout_nm[1] = {r->vec_out_name};
        if (!st && vin) {
            st = api->Run(r->vec_sess, NULL, vin_nm, (const OrtValue *const *)&vin, 1, vout_nm, 1, &vout);
        }
        int vec_ok = 0;
        if (!st && vout) {
            OrtTensorTypeAndShapeInfo *tsi = NULL;
            OrtStatus *s2 = api->GetTensorTypeAndShape(vout, &tsi);
            if (!s2 && tsi) {
                ONNXTensorElementDataType et = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
                size_t nd = 0;
                if (api->GetTensorElementType(tsi, &et) == NULL && et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT &&
                    api->GetDimensionsCount(tsi, &nd) == NULL && nd >= 2 && nd <= 4) {
                    int64_t dims[4] = {0};
                    if (api->GetDimensions(tsi, dims, nd) == NULL && dims[nd - 1] > 0 && dims[nd - 1] <= RVC_MAX_DIM) {
                        r->vec_dim = (int)dims[nd - 1];
                        vec_ok = 1;
                    }
                }
                api->ReleaseTensorTypeAndShapeInfo(tsi);
            } else {
                rvc_consume_st(api, s2);
            }
        } else if (st) {
            fprintf(stderr, "WARN ContentVec warmup failed: %s\n", api->GetErrorMessage(st));
            fflush(stderr);
            api->ReleaseStatus(st);
            st = NULL;
        }
        if (vin) api->ReleaseValue(vin);
        if (vout) api->ReleaseValue(vout);
        if (!vec_ok) return 0;
    }

    /* 2. FCPE optional */
    if (r->fcpe_sess) {
        nm = NULL;
        if ((st = api->SessionGetInputName(r->fcpe_sess, 0, alloc, &nm)) == NULL && nm) {
            snprintf(r->fcpe_in_name, sizeof(r->fcpe_in_name), "%s", nm);
            rvc_alloc_free(api, alloc, nm);
        } else {
            rvc_consume_st(api, st);
            snprintf(r->fcpe_in_name, sizeof(r->fcpe_in_name), "audio");
        }
        nm = NULL;
        if ((st = api->SessionGetOutputName(r->fcpe_sess, 0, alloc, &nm)) == NULL && nm) {
            snprintf(r->fcpe_out_name, sizeof(r->fcpe_out_name), "%s", nm);
            rvc_alloc_free(api, alloc, nm);
        } else {
            rvc_consume_st(api, st);
            snprintf(r->fcpe_out_name, sizeof(r->fcpe_out_name), "salience");
        }
        r->has_fcpe = 1;
        r->fcpe_fail_cnt = 0;
    }

    /* 3. RVC generator inputs/output (scan all names first; only use input 0 as phone fallback afterward) */
    r->rvc_in_phone[0] = r->rvc_in_plen[0] = r->rvc_in_pitch[0] = '\0';
    r->rvc_in_pitchf[0] = r->rvc_in_ds[0] = r->rvc_in_rnd[0] = r->rvc_out_audio[0] = '\0';
    r->rvc_has_f0 = 0;
    r->rvc_has_rnd = 0;
    r->rvc_rnd_ch = 192;
    char first_in_name[64] = {0};

    size_t nin = 0;
    if ((st = api->SessionGetInputCount(r->rvc_sess, &nin)) != NULL || nin < 3) {
        rvc_consume_st(api, st);
        return 0;
    }
    for (size_t i = 0; i < nin; i++) {
        nm = NULL;
        if ((st = api->SessionGetInputName(r->rvc_sess, i, alloc, &nm)) != NULL || !nm) {
            rvc_consume_st(api, st);
            continue;
        }
        if (i == 0) snprintf(first_in_name, sizeof(first_in_name), "%s", nm);
        if (rvc_str_ieq(nm, "phone") || rvc_str_ieq(nm, "feats")) {
            snprintf(r->rvc_in_phone, sizeof(r->rvc_in_phone), "%s", nm);
            ti = NULL;
            OrtStatus *s1 = api->SessionGetInputTypeInfo(r->rvc_sess, i, &ti);
            if (!s1 && ti) {
                const OrtTensorTypeAndShapeInfo *tsi = NULL;
                OrtStatus *s2 = api->CastTypeInfoToTensorInfo(ti, &tsi);
                if (!s2 && tsi) {
                    size_t nd = 0;
                    OrtStatus *s3 = api->GetDimensionsCount(tsi, &nd);
                    if (!s3 && nd == 3) {
                        int64_t dims[3] = {0};
                        OrtStatus *s4 = api->GetDimensions(tsi, dims, 3);
                        if (!s4 && dims[2] > 0 && dims[2] <= RVC_MAX_DIM && dims[2] != r->vec_dim) {
                            fprintf(stderr,
                                    "WARN RVC feature dim mismatch: voice expects %lld, ContentVec outputs %d\n",
                                    (long long)dims[2], r->vec_dim);
                            fflush(stderr);
                        }
                        rvc_consume_st(api, s4);
                    }
                    rvc_consume_st(api, s3);
                }
                rvc_consume_st(api, s2);
                api->ReleaseTypeInfo(ti);
            }
            rvc_consume_st(api, s1);
        } else if (rvc_str_ieq(nm, "phone_lengths") || rvc_str_ieq(nm, "p_len") || rvc_str_ieq(nm, "lengths")) {
            snprintf(r->rvc_in_plen, sizeof(r->rvc_in_plen), "%s", nm);
        } else if (rvc_str_ieq(nm, "pitch") || rvc_str_ieq(nm, "pitch_coarse")) {
            snprintf(r->rvc_in_pitch, sizeof(r->rvc_in_pitch), "%s", nm);
            r->rvc_has_f0 = 1;
        } else if (rvc_str_ieq(nm, "pitchf") || rvc_str_ieq(nm, "nsff0")) {
            snprintf(r->rvc_in_pitchf, sizeof(r->rvc_in_pitchf), "%s", nm);
            r->rvc_has_f0 = 1;
        } else if (rvc_str_ieq(nm, "ds") || rvc_str_ieq(nm, "sid")) {
            snprintf(r->rvc_in_ds, sizeof(r->rvc_in_ds), "%s", nm);
        } else if (rvc_str_ieq(nm, "rnd")) {
            snprintf(r->rvc_in_rnd, sizeof(r->rvc_in_rnd), "%s", nm);
            r->rvc_has_rnd = 1;
            ti = NULL;
            OrtStatus *s1 = api->SessionGetInputTypeInfo(r->rvc_sess, i, &ti);
            if (!s1 && ti) {
                const OrtTensorTypeAndShapeInfo *tsi = NULL;
                OrtStatus *s2 = api->CastTypeInfoToTensorInfo(ti, &tsi);
                if (!s2 && tsi) {
                    size_t nd = 0;
                    OrtStatus *s3 = api->GetDimensionsCount(tsi, &nd);
                    if (!s3 && nd == 3) {
                        int64_t dims[3] = {0};
                        OrtStatus *s4 = api->GetDimensions(tsi, dims, 3);
                        if (!s4 && dims[1] > 0 && dims[1] <= 512) r->rvc_rnd_ch = (int)dims[1];
                        rvc_consume_st(api, s4);
                    }
                    rvc_consume_st(api, s3);
                }
                rvc_consume_st(api, s2);
                api->ReleaseTypeInfo(ti);
            }
            rvc_consume_st(api, s1);
        }
        rvc_alloc_free(api, alloc, nm);
    }
    if (!r->rvc_in_phone[0] && first_in_name[0] &&
        !rvc_str_ieq(first_in_name, r->rvc_in_plen) && !rvc_str_ieq(first_in_name, r->rvc_in_pitch) &&
        !rvc_str_ieq(first_in_name, r->rvc_in_pitchf) && !rvc_str_ieq(first_in_name, r->rvc_in_ds) &&
        !rvc_str_ieq(first_in_name, r->rvc_in_rnd)) {
        snprintf(r->rvc_in_phone, sizeof(r->rvc_in_phone), "%s", first_in_name);
    }
    nm = NULL;
    if ((st = api->SessionGetOutputName(r->rvc_sess, 0, alloc, &nm)) == NULL && nm) {
        snprintf(r->rvc_out_audio, sizeof(r->rvc_out_audio), "%s", nm);
        rvc_alloc_free(api, alloc, nm);
    } else {
        rvc_consume_st(api, st);
        snprintf(r->rvc_out_audio, sizeof(r->rvc_out_audio), "audio");
    }

    if (!r->rvc_in_phone[0] || !r->rvc_in_plen[0] || !r->rvc_in_ds[0]) {
        fprintf(stderr, "WARN RVC model missing required inputs (phone/phone_lengths/ds)\n");
        fflush(stderr);
        return 0;
    }

    /* Warmup dummy pass (T=10 frames = 100 ms) to prime ORT + validate FP32 mono + auto-detect SR */
    const int T = 10;
    float dummy_phone[10 * RVC_MAX_DIM];
    memset(dummy_phone, 0, sizeof(dummy_phone));
    int64_t plen = T, ds = 0;
    int64_t pitch[10];
    float pitchf[10];
    for (int i = 0; i < T; i++) { pitch[i] = 100; pitchf[i] = 200.0f; }
    float dummy_rnd[512 * 10];
    memset(dummy_rnd, 0, sizeof(dummy_rnd));

    const char *in_names[6];
    OrtValue *in_vals[6] = {0};
    int ni = 0;
    int64_t sh_phone[3] = {1, T, r->vec_dim};
    int64_t sh_1[1] = {1};
    int64_t sh_p[2] = {1, T};
    int64_t sh_rnd[3] = {1, r->rvc_rnd_ch, T};

    st = api->CreateTensorWithDataAsOrtValue(r->mem, dummy_phone, (size_t)(T * r->vec_dim) * sizeof(float),
                                             sh_phone, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_vals[ni]);
    in_names[ni++] = r->rvc_in_phone;
    if (!st) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, &plen, sizeof(plen), sh_1, 1,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &in_vals[ni]);
        in_names[ni++] = r->rvc_in_plen;
    }
    if (!st && r->rvc_has_f0 && r->rvc_in_pitch[0]) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, pitch, (size_t)T * sizeof(int64_t), sh_p, 2,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &in_vals[ni]);
        in_names[ni++] = r->rvc_in_pitch;
    }
    if (!st && r->rvc_has_f0 && r->rvc_in_pitchf[0]) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, pitchf, (size_t)T * sizeof(float), sh_p, 2,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_vals[ni]);
        in_names[ni++] = r->rvc_in_pitchf;
    }
    if (!st) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, &ds, sizeof(ds), sh_1, 1,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &in_vals[ni]);
        in_names[ni++] = r->rvc_in_ds;
    }
    if (!st && r->rvc_has_rnd && r->rvc_in_rnd[0]) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, dummy_rnd, (size_t)(r->rvc_rnd_ch * T) * sizeof(float),
                                                 sh_rnd, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_vals[ni]);
        in_names[ni++] = r->rvc_in_rnd;
    }

    OrtValue *out_t = NULL;
    const char *out_names[1] = {r->rvc_out_audio};
    if (!st) {
        st = api->Run(r->rvc_sess, NULL, in_names, (const OrtValue *const *)in_vals, (size_t)ni, out_names, 1, &out_t);
    }
    int ok = 0;
    if (!st && out_t) {
        size_t out_n = rvc_validate_audio_tensor(api, out_t);
        if (out_n > 0) {
            double spf = (double)out_n / (double)T;
            if (spf >= 440.0) r->rvc_sr = 48000;
            else if (spf >= 360.0) r->rvc_sr = 40000;
            else r->rvc_sr = 32000;
            ok = 1;
        } else {
            fprintf(stderr, "WARN RVC model output is not mono float32 (FP16 or stereo ONNX is unsupported)\n");
            fflush(stderr);
        }
    } else if (st) {
        fprintf(stderr, "WARN RVC warmup failed: %s\n", api->GetErrorMessage(st));
        fflush(stderr);
        api->ReleaseStatus(st);
    }
    for (int i = 0; i < ni; i++) if (in_vals[i]) api->ReleaseValue(in_vals[i]);
    if (out_t) api->ReleaseValue(out_t);
    return ok;
}

/* Warmup FCPE session (100 ms dummy input) to verify GPU EP compatibility (e.g. DirectML STFT ops) */
static int rvc_warmup_fcpe(RvcEngine *r) {
    if (!r->fcpe_sess || !r->api || !r->mem) return 0;
    const OrtApi *api = r->api;
    OrtAllocator *alloc = NULL;
    OrtStatus *st = api->GetAllocatorWithDefaultOptions(&alloc);
    if (st || !alloc) {
        rvc_consume_st(api, st);
        return 0;
    }
    char *nm = NULL;
    if ((st = api->SessionGetInputName(r->fcpe_sess, 0, alloc, &nm)) == NULL && nm) {
        snprintf(r->fcpe_in_name, sizeof(r->fcpe_in_name), "%s", nm);
        rvc_alloc_free(api, alloc, nm);
    } else {
        rvc_consume_st(api, st);
        snprintf(r->fcpe_in_name, sizeof(r->fcpe_in_name), "audio");
    }
    nm = NULL;
    if ((st = api->SessionGetOutputName(r->fcpe_sess, 0, alloc, &nm)) == NULL && nm) {
        snprintf(r->fcpe_out_name, sizeof(r->fcpe_out_name), "%s", nm);
        rvc_alloc_free(api, alloc, nm);
    } else {
        rvc_consume_st(api, st);
        snprintf(r->fcpe_out_name, sizeof(r->fcpe_out_name), "salience");
    }
    float dummy[1600];
    memset(dummy, 0, sizeof(dummy));
    int64_t sh[3] = {1, 1600, 1};
    OrtValue *fin = NULL, *fout = NULL;
    const char *in_nm[1] = {r->fcpe_in_name};
    const char *out_nm[1] = {r->fcpe_out_name};
    st = api->CreateTensorWithDataAsOrtValue(r->mem, dummy, sizeof(dummy), sh, 3,
                                             ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &fin);
    if (!st && fin) {
        st = api->Run(r->fcpe_sess, NULL, in_nm, (const OrtValue *const *)&fin, 1, out_nm, 1, &fout);
    }
    int ok = (!st && fout != NULL);
    if (st) {
        fprintf(stderr, "WARN FCPE warmup failed: %s\n", api->GetErrorMessage(st));
        fflush(stderr);
        api->ReleaseStatus(st);
    }
    if (fin) api->ReleaseValue(fin);
    if (fout) api->ReleaseValue(fout);
    return ok;
}

/* Synchronous model load with automatic GPU -> CPU fallback on CreateSession / warmup failure */
static int rvc_load_sync_impl(RvcEngine *r, const char *voice_path, const char *vec_path, const char *fcpe_path,
                              const char *index_path, int ep_pref, int allow_cpu_fallback) {
    if (!r->w_feats || !r->w_rnd || !r->w_slice48) {
        __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
        return 0;
    }
    pthread_mutex_lock(&r->state_lock);
    rvc_release_sessions(r);
    __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);

    if (!voice_path || !voice_path[0] || !vec_path || !vec_path[0] ||
        !n3k0_file_exists_utf8(voice_path) || !n3k0_file_exists_utf8(vec_path)) {
        fprintf(stderr, "WARN RVC model file not found (voice='%s', vec='%s')\n",
                voice_path ? voice_path : "", vec_path ? vec_path : "");
        fflush(stderr);
        __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&r->state_lock);
        return 0;
    }

    if (!r->ort_held) {
        if (!n3k0_ort_acquire(&r->api, &r->env, &r->mem, &r->lib)) {
            __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&r->state_lock);
            return 0;
        }
        r->ort_held = 1;
    }

    const OrtApi *api = r->api;
    OrtStatus *st = NULL;
    int ep_vec = N3K0_EP_ACTIVE_CPU, ep_rvc = N3K0_EP_ACTIVE_CPU;

    st = api->CreateSessionOptions(&r->vec_opts);
    if (st) goto fail;
    ep_vec = n3k0_ort_configure_options(api, r->lib, r->vec_opts, ep_pref, 6);
    st = n3k0_ort_create_session_utf8(api, r->env, vec_path, r->vec_opts, &r->vec_sess);
    if (st) goto fail;

    if (fcpe_path && fcpe_path[0] && n3k0_file_exists_utf8(fcpe_path)) {
        int fcpe_ep_used = N3K0_EP_ACTIVE_CPU;
        st = api->CreateSessionOptions(&r->fcpe_opts);
        if (!st) {
            fcpe_ep_used = n3k0_ort_configure_options(api, r->lib, r->fcpe_opts, ep_pref, 4);
            st = n3k0_ort_create_session_utf8(api, r->env, fcpe_path, r->fcpe_opts, &r->fcpe_sess);
        }
        int fcpe_ok = (!st && r->fcpe_sess && rvc_warmup_fcpe(r));
        if (!fcpe_ok && fcpe_ep_used != N3K0_EP_ACTIVE_CPU && ep_pref != N3K0_EP_CPU) {
            /* Retry lightweight FCPE pitch extractor on CPU (~3 ms) if GPU EP lacks STFT/FFT ops */
            if (st) { api->ReleaseStatus(st); st = NULL; }
            if (r->fcpe_sess) { api->ReleaseSession(r->fcpe_sess); r->fcpe_sess = NULL; }
            if (r->fcpe_opts) { api->ReleaseSessionOptions(r->fcpe_opts); r->fcpe_opts = NULL; }
            fprintf(stderr, "WARN FCPE GPU session failed — retrying FCPE on CPU\n");
            fflush(stderr);
            st = api->CreateSessionOptions(&r->fcpe_opts);
            if (!st) {
                n3k0_ort_configure_options(api, r->lib, r->fcpe_opts, N3K0_EP_CPU, 4);
                st = n3k0_ort_create_session_utf8(api, r->env, fcpe_path, r->fcpe_opts, &r->fcpe_sess);
            }
            fcpe_ok = (!st && r->fcpe_sess && rvc_warmup_fcpe(r));
        }
        if (!fcpe_ok) {
            fprintf(stderr, "WARN FCPE failed to load (%s), falling back to Viterbi pitch\n",
                    st ? api->GetErrorMessage(st) : "warmup failed");
            fflush(stderr);
            if (st) { api->ReleaseStatus(st); st = NULL; }
            if (r->fcpe_sess) { api->ReleaseSession(r->fcpe_sess); r->fcpe_sess = NULL; }
            if (r->fcpe_opts) { api->ReleaseSessionOptions(r->fcpe_opts); r->fcpe_opts = NULL; }
        }
    }

    st = api->CreateSessionOptions(&r->rvc_opts);
    if (st) goto fail;
    ep_rvc = n3k0_ort_configure_options(api, r->lib, r->rvc_opts, ep_pref, 6);
    st = n3k0_ort_create_session_utf8(api, r->env, voice_path, r->rvc_opts, &r->rvc_sess);
    if (st) goto fail;

    if (!rvc_inspect_models(r)) goto fail;

    if (index_path && index_path[0]) {
        rvc_load_npy_index(r, index_path, r->vec_dim);
    }

    r->rvc_ep_active = (ep_rvc != N3K0_EP_ACTIVE_CPU) ? ep_rvc : ep_vec;
    r->warned_run = 0;
    __atomic_store_n(&r->ep_active_pub, r->rvc_ep_active, __ATOMIC_RELEASE);
    __atomic_store_n(&r->sr_pub, r->rvc_sr, __ATOMIC_RELEASE);
    __atomic_add_fetch(&r->load_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&r->ready, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
    fprintf(stderr, "INFO RVC Persona ready (sr=%d Hz, dim=%d, f0=%s, ep=%s, idx=%d)\n",
            r->rvc_sr, r->vec_dim, r->has_fcpe ? "fcpe" : "viterbi",
            n3k0_ort_ep_name(r->rvc_ep_active), r->idx_rows);
    fflush(stderr);
    pthread_mutex_unlock(&r->state_lock);
    return 1;

fail:
    if (st && api) {
        fprintf(stderr, "WARN RVC Persona load failed: %s\n", api->GetErrorMessage(st));
        fflush(stderr);
        api->ReleaseStatus(st);
    }
    int used_gpu = (ep_vec != N3K0_EP_ACTIVE_CPU || ep_rvc != N3K0_EP_ACTIVE_CPU);
    rvc_release_sessions(r);
    pthread_mutex_unlock(&r->state_lock);
    if (allow_cpu_fallback && used_gpu && ep_pref != N3K0_EP_CPU) {
        fprintf(stderr, "WARN RVC GPU session failed — retrying on CPU\n");
        fflush(stderr);
        return rvc_load_sync_impl(r, voice_path, vec_path, fcpe_path, index_path, N3K0_EP_CPU, 0);
    }
    __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
    return 0;
}

static int rvc_load_sync(RvcEngine *r, const char *voice_path, const char *vec_path, const char *fcpe_path,
                         const char *index_path, int ep_pref) {
    return rvc_load_sync_impl(r, voice_path, vec_path, fcpe_path, index_path, ep_pref, 1);
}

/* Precomputed polyphase 16-tap Blackman-sinc resampler for ONLY the active output slice [out_start..out_start+out_len) */
static void rvc_resample_slice_to_48k(const float *src, int src_n, int src_sr, int out_start, int out_len,
                                      float *dst) {
    if (out_len <= 0) return;
    if (src_n <= 0) {
        memset(dst, 0, (size_t)out_len * sizeof(float));
        return;
    }
    if (src_sr == RVC_SR_OUT) {
        for (int i = 0; i < out_len; i++) {
            int si = out_start + i;
            dst[i] = (si >= 0 && si < src_n) ? src[si] : 0.0f;
        }
        return;
    }
    const int half = 7;
    if (src_sr == 40000) {
        for (int i = 0; i < out_len; i++) {
            int oi = out_start + i;
            int idx = (oi * 5) / 6;
            int ph = oi % 6;
            if (ph < 0) ph += 6;
            const float *c = g_rvc_sinc40[ph];
            float acc = 0.0f;
            if (idx >= half && idx + 8 < src_n) {
                const float *p = src + idx - half;
                for (int k = 0; k < 16; k++) acc += c[k] * p[k];
            } else {
                for (int k = 0; k < 16; k++) {
                    int si = idx - half + k;
                    if (si < 0) si = 0;
                    else if (si >= src_n) si = src_n - 1;
                    acc += c[k] * src[si];
                }
            }
            dst[i] = acc;
        }
        return;
    }
    if (src_sr == 32000) {
        for (int i = 0; i < out_len; i++) {
            int oi = out_start + i;
            int idx = (oi * 2) / 3;
            int ph = oi % 3;
            if (ph < 0) ph += 3;
            const float *c = g_rvc_sinc32[ph];
            float acc = 0.0f;
            if (idx >= half && idx + 8 < src_n) {
                const float *p = src + idx - half;
                for (int k = 0; k < 16; k++) acc += c[k] * p[k];
            } else {
                for (int k = 0; k < 16; k++) {
                    int si = idx - half + k;
                    if (si < 0) si = 0;
                    else if (si >= src_n) si = src_n - 1;
                    acc += c[k] * src[si];
                }
            }
            dst[i] = acc;
        }
        return;
    }
    /* Generic fallback for any exotic sample rate */
    double ratio = (double)src_sr / (double)RVC_SR_OUT;
    for (int i = 0; i < out_len; i++) {
        double pos = (double)(out_start + i) * ratio;
        int idx = (int)floor(pos);
        double frac = pos - (double)idx;
        double acc = 0.0, wsum = 0.0;
        for (int k = -half; k <= half + 1; k++) {
            double x = (double)k - frac;
            double sc = fabs(x) < 1e-8 ? 1.0 : sin(M_PI * x) / (M_PI * x);
            double u = 0.5 + x / 16.0;
            double w = (u <= 0.0 || u >= 1.0) ? 0.0 : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
            double c = sc * w;
            int si = idx + k;
            if (si < 0) si = 0;
            else if (si >= src_n) si = src_n - 1;
            acc += c * (double)src[si];
            wsum += c;
        }
        dst[i] = (wsum > 1e-9) ? (float)(acc / wsum) : 0.0f;
    }
}

/* 4x unrolled cosine top-8 feature index retrieval on active frames */
static void rvc_apply_index(const RvcEngine *r, float *feats, const float *f0, int T, int start_f,
                            double index_rate, double protect) {
    if (!r->idx_raw || !r->idx_norm || r->idx_rows <= 0 || r->idx_dim != r->vec_dim || index_rate <= 0.01) return;
    const int D = r->vec_dim;
    const int K = 8;
    const int rows = r->idx_rows;
    int stride = (rows > 16384) ? (rows / 16384 + 1) : 1;
    if (start_f < 0) start_f = 0;

    float qnorm[RVC_MAX_DIM];
    float retr[RVC_MAX_DIM];
    for (int t = start_f; t < T; t++) {
        float *ft = feats + (size_t)t * (size_t)D;
        double rate = index_rate;
        if (f0[t] <= 0.0f) {
            rate *= (1.0 - 2.0 * protect);
            if (rate <= 0.01) continue;
        }
        double qs = 0.0;
        for (int d = 0; d < D; d++) qs += (double)ft[d] * (double)ft[d];
        float qinv = (float)(1.0 / sqrt(qs + 1e-12));
        for (int d = 0; d < D; d++) qnorm[d] = ft[d] * qinv;

        float best_s[8];
        int best_i[8];
        for (int k = 0; k < K; k++) { best_s[k] = -1e9f; best_i[k] = -1; }
        const int d4 = D & ~3;
        for (int i = 0; i < rows; i += stride) {
            const float *rn = r->idx_norm + (size_t)i * (size_t)D;
            float s0 = 0.0f, s1 = 0.0f, s2 = 0.0f, s3 = 0.0f;
            for (int d = 0; d < d4; d += 4) {
                s0 += qnorm[d]     * rn[d];
                s1 += qnorm[d + 1] * rn[d + 1];
                s2 += qnorm[d + 2] * rn[d + 2];
                s3 += qnorm[d + 3] * rn[d + 3];
            }
            float dot = (s0 + s1) + (s2 + s3);
            for (int d = d4; d < D; d++) dot += qnorm[d] * rn[d];
            if (dot > best_s[K - 1]) {
                int p = K - 1;
                while (p > 0 && dot > best_s[p - 1]) {
                    best_s[p] = best_s[p - 1];
                    best_i[p] = best_i[p - 1];
                    p--;
                }
                best_s[p] = dot;
                best_i[p] = i;
            }
        }
        double wsum = 0.0;
        double ws[8];
        for (int k = 0; k < K; k++) {
            if (best_i[k] < 0) { ws[k] = 0.0; continue; }
            double dist = fmax(1.0 - (double)best_s[k], 1e-4);
            ws[k] = 1.0 / (dist * dist);
            wsum += ws[k];
        }
        if (wsum <= 1e-12) continue;
        memset(retr, 0, (size_t)D * sizeof(float));
        for (int k = 0; k < K; k++) {
            if (best_i[k] < 0 || ws[k] <= 0.0) continue;
            float w = (float)(ws[k] / wsum);
            const float *src = r->idx_raw + (size_t)best_i[k] * (size_t)D;
            for (int d = 0; d < D; d++) retr[d] += w * src[d];
        }
        float a = (float)rate, b = 1.0f - a;
        for (int d = 0; d < D; d++) ft[d] = b * ft[d] + a * retr[d];
    }
}

/* Execute one full ContentVec + FCPE/Viterbi + RVC v2 + Polyphase Slice Resample + SOLA step */
static void rvc_infer_chunk(RvcEngine *r, const float *in16, const float *viterbi_f0, int n16, int chunk_ms,
                            const RvcCtl *ctl, float *out_chunk48) {
    const int chunk48 = (chunk_ms * RVC_SR_OUT) / 1000;
    const int right16 = (RVC_CTX_RIGHT_MS * RVC_SR_IN) / 1000;
    const int chunk16 = (chunk_ms * RVC_SR_IN) / 1000;

    if (!r->w_feats || !r->w_rnd || !r->w_slice48) {
        memset(out_chunk48, 0, (size_t)chunk48 * sizeof(float));
        return;
    }

    /* 1. Silence bypass on chunk+lookahead (wakes early on onsets), while RMS mix uses chunk-only RMS */
    int act_start16 = n16 - right16 - chunk16;
    if (act_start16 < 0) act_start16 = 0;
    double chunk_sq = 0.0, look_sq = 0.0;
    int chunk_n = (act_start16 + chunk16 <= n16) ? chunk16 : (n16 - act_start16);
    int act_n = (act_start16 + chunk16 + right16 <= n16) ? (chunk16 + right16) : (n16 - act_start16);
    for (int i = 0; i < act_n; i++) {
        double v = (double)in16[act_start16 + i];
        look_sq += v * v;
        if (i < chunk_n) chunk_sq += v * v;
    }
    double act_rms = sqrt(look_sq / (double)(act_n > 0 ? act_n : 1));
    double chunk_rms = sqrt(chunk_sq / (double)(chunk_n > 0 ? chunk_n : 1));
    if (act_rms < 0.0008 || !__atomic_load_n(&r->ready, __ATOMIC_ACQUIRE)) {
        memset(out_chunk48, 0, (size_t)chunk48 * sizeof(float));
        if (r->have_sola) {
            for (int i = 0; i < RVC_SOLA_LEN && i < chunk48; i++) {
                float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(RVC_SOLA_LEN - 1));
                out_chunk48[i] = r->sola_tail[i] * (1.0f - a);
            }
            memset(r->sola_tail, 0, sizeof(r->sola_tail));
            r->have_sola = 0;
        }
        r->w_rnd_valid = 0;
        return;
    }

    pthread_mutex_lock(&r->state_lock);
    if (!r->vec_sess || !r->rvc_sess || !r->api) {
        pthread_mutex_unlock(&r->state_lock);
        memset(out_chunk48, 0, (size_t)chunk48 * sizeof(float));
        return;
    }

    double t0 = rvc_now_ms();
    const OrtApi *api = r->api;
    OrtStatus *st = NULL;
    OrtValue *vec_in = NULL, *vec_out = NULL;
    OrtValue *fcpe_in = NULL, *fcpe_out = NULL;
    OrtValue *rvc_vals[6] = {0};
    OrtValue *rvc_out = NULL;
    int ni = 0;

    /* 2. ContentVec forward pass */
    int64_t vec_sh2[2] = {1, n16};
    int64_t vec_sh3[3] = {1, 1, n16};
    st = api->CreateTensorWithDataAsOrtValue(
        r->mem, (void *)in16, (size_t)n16 * sizeof(float),
        (r->vec_in_rank == 2) ? vec_sh2 : vec_sh3, (size_t)r->vec_in_rank,
        ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &vec_in);
    const char *vin_nm[1] = {r->vec_in_name};
    const char *vout_nm[1] = {r->vec_out_name};
    if (!st) st = api->Run(r->vec_sess, NULL, vin_nm, (const OrtValue *const *)&vec_in, 1, vout_nm, 1, &vec_out);
    if (st || !vec_out) goto run_fail;

    OrtTensorTypeAndShapeInfo *vi = NULL;
    ONNXTensorElementDataType vet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
    int64_t vdims[4] = {0};
    size_t vnd = 0;
    float *vdata = NULL;
    st = api->GetTensorTypeAndShape(vec_out, &vi);
    if (!st && vi) {
        st = api->GetTensorElementType(vi, &vet);
        if (!st) st = api->GetDimensionsCount(vi, &vnd);
        if (!st && vnd == 3) st = api->GetDimensions(vi, vdims, 3);
        api->ReleaseTensorTypeAndShapeInfo(vi);
    }
    if (!st && vet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) st = api->GetTensorMutableData(vec_out, (void **)&vdata);
    if (st || !vdata || vet != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT || vnd != 3 ||
        vdims[0] != 1 || vdims[1] <= 0 || vdims[2] != r->vec_dim) goto run_fail;

    int T_vec = (int)vdims[1];
    int T = T_vec * 2;
    if (T > RVC_MAX_FRAMES) T = RVC_MAX_FRAMES;
    const int D = r->vec_dim;
    for (int t = 0; t < T; t++) {
        int sv = t / 2;
        if (sv >= T_vec) sv = T_vec - 1;
        memcpy(r->w_feats + (size_t)t * (size_t)D, vdata + (size_t)sv * (size_t)D, (size_t)D * sizeof(float));
    }

    /* 3. Pitch extraction (FCPE ONNX when loaded, else lag-compensated Viterbi F0 fallback) */
    float f0_hz[RVC_MAX_FRAMES];
    memset(f0_hz, 0, sizeof(f0_hz));
    int got_fcpe = 0;
    if (r->has_fcpe && r->fcpe_sess) {
        int64_t fsh[2] = {1, n16};
        st = api->CreateTensorWithDataAsOrtValue(r->mem, (void *)in16, (size_t)n16 * sizeof(float), fsh, 2,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &fcpe_in);
        const char *fin_nm[1] = {r->fcpe_in_name};
        const char *fout_nm[1] = {r->fcpe_out_name};
        if (!st) st = api->Run(r->fcpe_sess, NULL, fin_nm, (const OrtValue *const *)&fcpe_in, 1, fout_nm, 1, &fcpe_out);
        if (!st && fcpe_out) {
            OrtTensorTypeAndShapeInfo *fi = NULL;
            ONNXTensorElementDataType fet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
            int64_t fdims[4] = {0};
            size_t fnd = 0;
            float *sal = NULL;
            OrtStatus *s1 = api->GetTensorTypeAndShape(fcpe_out, &fi);
            if (!s1 && fi) {
                OrtStatus *s2 = api->GetTensorElementType(fi, &fet);
                OrtStatus *s3 = !s2 ? api->GetDimensionsCount(fi, &fnd) : NULL;
                OrtStatus *s4 = (!s2 && !s3 && fnd == 3) ? api->GetDimensions(fi, fdims, 3) : NULL;
                OrtStatus *s5 = (!s2 && !s3 && !s4 && fet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT &&
                                 fdims[0] == 1 && fdims[1] > 0 && fdims[2] == RVC_FCPE_BINS)
                                    ? api->GetTensorMutableData(fcpe_out, (void **)&sal)
                                    : NULL;
                if (!s2 && !s3 && !s4 && !s5 && sal) {
                    int tf = (int)fdims[1];
                    int foff = (tf > T) ? 1 : 0;
                    for (int t = 0; t < T; t++) {
                        int sf = t + foff;
                        if (sf >= tf) sf = tf - 1;
                        if (sf < 0) continue;
                        const float *row = sal + (size_t)sf * RVC_FCPE_BINS;
                        int pk = 0;
                        float mv = row[0];
                        for (int b = 1; b < RVC_FCPE_BINS; b++) {
                            if (row[b] > mv) { mv = row[b]; pk = b; }
                        }
                        if (mv > 0.05f) {
                            double wsum = 0.0, csum = 0.0;
                            int lo = pk - 4 < 0 ? 0 : pk - 4;
                            int hi = pk + 4 >= RVC_FCPE_BINS ? (RVC_FCPE_BINS - 1) : pk + 4;
                            for (int b = lo; b <= hi; b++) {
                                double w = row[b] > 0.0f ? (double)row[b] : 0.0;
                                wsum += w;
                                csum += w * r->fcpe_cents[b];
                            }
                            if (wsum > 1e-12) {
                                double cents = csum / wsum;
                                f0_hz[t] = (float)(10.0 * pow(2.0, cents / 1200.0));
                            }
                        }
                    }
                    got_fcpe = 1;
                    r->fcpe_fail_cnt = 0;
                }
                rvc_consume_st(api, s2);
                rvc_consume_st(api, s3);
                rvc_consume_st(api, s4);
                rvc_consume_st(api, s5);
                api->ReleaseTensorTypeAndShapeInfo(fi);
            }
            rvc_consume_st(api, s1);
        }
        if (st) { api->ReleaseStatus(st); st = NULL; }
        if (!got_fcpe && ++r->fcpe_fail_cnt >= 5) {
            fprintf(stderr, "WARN FCPE failed repeatedly — switching to Viterbi pitch fallback\n");
            fflush(stderr);
            r->has_fcpe = 0;
        }
    }
    if (!got_fcpe && viterbi_f0) {
        int n_vit = n16 / 160;
        int lag_f = ctl->low_latency ? 4 : 5;
        for (int t = 0; t < T; t++) {
            int idx = t + lag_f;
            if (idx >= n_vit) idx = n_vit - 1;
            f0_hz[t] = (idx >= 0 && idx < RVC_MAX_FRAMES) ? viterbi_f0[idx] : 0.0f;
        }
    }

    /* 4. Optional cosine feature index retrieval on active frames */
    if (r->idx_rows > 0 && ctl->index_rate > 0.01) {
        int start_f = T - (chunk_ms + RVC_CTX_RIGHT_MS) / 10 - 6;
        rvc_apply_index(r, r->w_feats, f0_hz, T, start_f, ctl->index_rate, ctl->protect);
    }

    /* 5. Pitch shift + RVC v2 mel-quantization */
    double shift_st = ctl->pitch_st;
    if (ctl->auto_pitch && ctl->speaker_f0 > 55.0 && ctl->target_hz > 60.0) {
        shift_st = 12.0 * log2(ctl->target_hz / ctl->speaker_f0);
        if (shift_st < -16.0) shift_st = -16.0;
        if (shift_st > 16.0) shift_st = 16.0;
    }
    double f0_mul = pow(2.0, shift_st / 12.0);
    const double mel_min = 1127.0 * log(1.0 + 50.0 / 700.0);
    const double mel_max = 1127.0 * log(1.0 + 1100.0 / 700.0);
    int64_t pitch_q[RVC_MAX_FRAMES];
    float pitch_f[RVC_MAX_FRAMES];
    for (int t = 0; t < T; t++) {
        double f = (double)f0_hz[t];
        if (f > 1.0) {
            f *= f0_mul;
            if (f < 50.0) f = 50.0;
            if (f > 1100.0) f = 1100.0;
            pitch_f[t] = (float)f;
            double fm = 1127.0 * log(1.0 + f / 700.0);
            int q = (int)llround((fm - mel_min) * 254.0 / (mel_max - mel_min) + 1.0);
            if (q < 1) q = 1;
            if (q > 255) q = 255;
            pitch_q[t] = (int64_t)q;
        } else {
            pitch_f[t] = 0.0f;
            pitch_q[t] = 0;
        }
    }

    /* 6. RVC v2 generator forward pass */
    int64_t plen = (int64_t)T;
    int64_t ds = (int64_t)(ctl->sid >= 0 ? ctl->sid : 0);
    const char *in_names[6];
    int64_t sh_phone[3] = {1, T, D};
    int64_t sh_1[1] = {1};
    int64_t sh_p[2] = {1, T};
    int64_t sh_rnd[3] = {1, r->rvc_rnd_ch, T};

    st = api->CreateTensorWithDataAsOrtValue(r->mem, r->w_feats, (size_t)(T * D) * sizeof(float),
                                             sh_phone, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &rvc_vals[ni]);
    in_names[ni++] = r->rvc_in_phone;
    if (!st) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, &plen, sizeof(plen), sh_1, 1,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &rvc_vals[ni]);
        in_names[ni++] = r->rvc_in_plen;
    }
    if (!st && r->rvc_has_f0 && r->rvc_in_pitch[0]) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, pitch_q, (size_t)T * sizeof(int64_t), sh_p, 2,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &rvc_vals[ni]);
        in_names[ni++] = r->rvc_in_pitch;
    }
    if (!st && r->rvc_has_f0 && r->rvc_in_pitchf[0]) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, pitch_f, (size_t)T * sizeof(float), sh_p, 2,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &rvc_vals[ni]);
        in_names[ni++] = r->rvc_in_pitchf;
    }
    if (!st) {
        st = api->CreateTensorWithDataAsOrtValue(r->mem, &ds, sizeof(ds), sh_1, 1,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &rvc_vals[ni]);
        in_names[ni++] = r->rvc_in_ds;
    }
    if (!st && r->rvc_has_rnd && r->rvc_in_rnd[0]) {
        const int ch = r->rvc_rnd_ch;
        const int hop_f = chunk_ms / 10;
        const float rnd_scale = 0.30f;
        if (r->w_rnd_valid == T && hop_f > 0 && hop_f < T) {
            int keep = T - hop_f;
            for (int c = 0; c < ch; c++) {
                float *row = r->w_rnd + (size_t)c * (size_t)T;
                memmove(row, row + hop_f, (size_t)keep * sizeof(float));
                for (int t = keep; t < T; t++) row[t] = rvc_randn(&r->rng) * rnd_scale;
            }
        } else {
            const size_t rn = (size_t)ch * (size_t)T;
            for (size_t i = 0; i < rn; i++) r->w_rnd[i] = rvc_randn(&r->rng) * rnd_scale;
            r->w_rnd_valid = T;
        }
        const size_t rn = (size_t)ch * (size_t)T;
        st = api->CreateTensorWithDataAsOrtValue(r->mem, r->w_rnd, rn * sizeof(float), sh_rnd, 3,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &rvc_vals[ni]);
        in_names[ni++] = r->rvc_in_rnd;
    }
    const char *rout_nm[1] = {r->rvc_out_audio};
    if (!st) st = api->Run(r->rvc_sess, NULL, in_names, (const OrtValue *const *)rvc_vals, (size_t)ni, rout_nm, 1, &rvc_out);
    if (st || !rvc_out) goto run_fail;

    size_t out_n = rvc_validate_audio_tensor(api, rvc_out);
    float *yraw = NULL;
    if (out_n >= 1024) st = api->GetTensorMutableData(rvc_out, (void **)&yraw);
    if (st || !yraw || out_n < 1024) goto run_fail;

    /* 7. Polyphase resample ONLY the active SOLA+chunk slice (~200 ms instead of full ~700 ms) */
    int n48 = (int)floor((double)out_n * (double)RVC_SR_OUT / (double)r->rvc_sr);
    const int right48 = (RVC_CTX_RIGHT_MS * RVC_SR_OUT) / 1000;
    int start0 = n48 - right48 - chunk48;
    if (start0 < RVC_SOLA_HALF) start0 = RVC_SOLA_HALF;
    if (start0 + RVC_SOLA_HALF + chunk48 + RVC_SOLA_LEN > n48) {
        start0 = n48 - chunk48 - RVC_SOLA_LEN - RVC_SOLA_HALF;
        if (start0 < 0) start0 = 0;
    }
    int slice_origin = start0 - RVC_SOLA_HALF;
    if (slice_origin < 0) slice_origin = 0;
    int slice_end = start0 + RVC_SOLA_HALF + chunk48 + RVC_SOLA_LEN;
    if (slice_end > n48) slice_end = n48;
    int slice_len = slice_end - slice_origin;
    if (slice_len > RVC_SLICE48_CAP) slice_len = RVC_SLICE48_CAP;
    rvc_resample_slice_to_48k(yraw, (int)out_n, r->rvc_sr, slice_origin, slice_len, r->w_slice48);

    /* 8. SOLA cross-correlation phase lock inside the resampled slice */
    int local_start0 = start0 - slice_origin;
    int best_off = 0;
    if (r->have_sola && local_start0 >= RVC_SOLA_HALF && local_start0 + RVC_SOLA_HALF + RVC_SOLA_LEN <= slice_len) {
        double tail_e = 0.0;
        for (int i = 0; i < RVC_SOLA_LEN; i++) tail_e += (double)r->sola_tail[i] * (double)r->sola_tail[i];
        if (tail_e > 1e-10) {
            double best_cc = -2.0;
            for (int pass = 0; pass < 2; pass++) {
                int lo = pass ? (best_off - 1) : -RVC_SOLA_HALF;
                int hi = pass ? (best_off + 1) : RVC_SOLA_HALF;
                int step = pass ? 1 : 2;
                if (lo < -RVC_SOLA_HALF) lo = -RVC_SOLA_HALF;
                if (hi > RVC_SOLA_HALF) hi = RVC_SOLA_HALF;
                for (int d = lo; d <= hi; d += step) {
                    const float *cand = r->w_slice48 + local_start0 + d;
                    double dot = 0.0, ce = 0.0;
                    for (int i = 0; i < RVC_SOLA_LEN; i++) {
                        double c = (double)cand[i];
                        dot += (double)r->sola_tail[i] * c;
                        ce += c * c;
                    }
                    double cc = dot / sqrt(tail_e * ce + 1e-12);
                    if (cc > best_cc) {
                        best_cc = cc;
                        best_off = d;
                    }
                }
            }
        }
    }

    int sidx = local_start0 + best_off;
    if (sidx < 0) sidx = 0;
    for (int i = 0; i < chunk48; i++) {
        float v = (sidx + i < slice_len) ? r->w_slice48[sidx + i] : 0.0f;
        out_chunk48[i] = isfinite(v) ? v : 0.0f;
    }

    /* Optional gentle RMS envelope mix using chunk-only input RMS (never lookahead-polluted) */
    float gf = 1.0f;
    if (ctl->rms_mix > 0.01 && chunk_rms > 1e-5) {
        double out_sq = 0.0;
        for (int i = 0; i < chunk48; i++) out_sq += (double)out_chunk48[i] * (double)out_chunk48[i];
        double out_rms = sqrt(out_sq / (double)chunk48 + 1e-12);
        if (out_rms > 1e-5) {
            double g = pow(chunk_rms / out_rms, ctl->rms_mix);
            if (g < 0.30) g = 0.30;
            if (g > 2.20) g = 2.20;
            gf = (float)g;
            for (int i = 0; i < chunk48; i++) out_chunk48[i] *= gf;
        }
    }

    /* Raised-cosine SOLA crossfade with previous chunk's tail BEFORE saving the new tail */
    if (r->have_sola) {
        for (int i = 0; i < RVC_SOLA_LEN && i < chunk48; i++) {
            float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(RVC_SOLA_LEN - 1));
            out_chunk48[i] = r->sola_tail[i] * (1.0f - a) + out_chunk48[i] * a;
        }
    }
    for (int i = 0; i < RVC_SOLA_LEN; i++) {
        float v = (sidx + chunk48 + i < slice_len) ? r->w_slice48[sidx + chunk48 + i] * gf : 0.0f;
        r->sola_tail[i] = isfinite(v) ? v : 0.0f;
    }
    r->have_sola = 1;
    goto cleanup_ok;

run_fail:
    if (!r->warned_run) {
        fprintf(stderr, "WARN RVC Persona inference failed: %s\n",
                (st && api) ? api->GetErrorMessage(st) : "tensor error");
        fflush(stderr);
        r->warned_run = 1;
    }
    if (st && api) api->ReleaseStatus(st);
    memset(out_chunk48, 0, (size_t)chunk48 * sizeof(float));
    memset(r->sola_tail, 0, sizeof(r->sola_tail));
    r->have_sola = 0;

cleanup_ok:
    if (vec_in) api->ReleaseValue(vec_in);
    if (vec_out) api->ReleaseValue(vec_out);
    if (fcpe_in) api->ReleaseValue(fcpe_in);
    if (fcpe_out) api->ReleaseValue(fcpe_out);
    for (int i = 0; i < ni; i++) if (rvc_vals[i]) api->ReleaseValue(rvc_vals[i]);
    if (rvc_out) api->ReleaseValue(rvc_out);
    double elapsed = rvc_now_ms() - t0;
    if (elapsed < 0.0) elapsed = 0.0;
    if (elapsed > 9999.0) elapsed = 9999.0;
    __atomic_store_n(&r->last_ms_x10, (int)llround(elapsed * 10.0), __ATOMIC_RELEASE);
    pthread_mutex_unlock(&r->state_lock);
}

static void *rvc_worker_loop(void *arg) {
    RvcEngine *r = (RvcEngine *)arg;
    float *local_in = (float *)malloc(sizeof(float) * RVC_MAX_IN16);
    float local_f0[RVC_MAX_FRAMES];
    float *local_out = (float *)malloc(sizeof(float) * RVC_MAX_CHUNK48);
    if (!local_in || !local_out) {
        free(local_in);
        free(local_out);
        return NULL;
    }
    for (;;) {
        pthread_mutex_lock(&r->work_lock);
        while (!r->job_pending && !r->work_stop) {
            pthread_cond_wait(&r->work_cv, &r->work_lock);
        }
        if (r->work_stop) {
            pthread_mutex_unlock(&r->work_lock);
            break;
        }
        int n16 = r->job_n16;
        int chunk_ms = r->job_chunk_ms;
        RvcCtl ctl = r->job_ctl;
        uint32_t my_gen = r->reset_gen;
        memcpy(local_in, r->job_in16, (size_t)n16 * sizeof(float));
        memcpy(local_f0, r->job_f0, sizeof(local_f0));
        r->job_pending = 0;
        pthread_mutex_unlock(&r->work_lock);

        if (my_gen != r->worker_gen) {
            memset(r->sola_tail, 0, sizeof(r->sola_tail));
            r->have_sola = 0;
            r->w_rnd_valid = 0;
            r->worker_gen = my_gen;
        }

        int chunk48 = (chunk_ms * RVC_SR_OUT) / 1000;
        rvc_infer_chunk(r, local_in, local_f0, n16, chunk_ms, &ctl, local_out);

        pthread_mutex_lock(&r->work_lock);
        if (my_gen == r->reset_gen && !r->work_stop) {
            memcpy(r->done_out48, local_out, (size_t)chunk48 * sizeof(float));
            r->done_n48 = chunk48;
            __atomic_store_n(&r->job_ready, 1, __ATOMIC_RELEASE);
        }
        pthread_mutex_unlock(&r->work_lock);
    }
    free(local_in);
    free(local_out);
    return NULL;
}

/* Persistent async control thread handles model load/unload so audio thread NEVER blocks */
static void *rvc_ctrl_loop(void *arg) {
    RvcEngine *r = (RvcEngine *)arg;
    for (;;) {
        pthread_mutex_lock(&r->ctrl_lock);
        while (r->ctrl_cmd == 0 && !r->ctrl_stop) {
            pthread_cond_wait(&r->ctrl_cv, &r->ctrl_lock);
        }
        if (r->ctrl_stop) {
            pthread_mutex_unlock(&r->ctrl_lock);
            break;
        }
        int cmd = r->ctrl_cmd;
        char v[1024], c[1024], f[1024], idx[1024];
        int ep = r->req_ep;
        if (cmd == 1) {
            snprintf(v, sizeof(v), "%s", r->req_voice);
            snprintf(c, sizeof(c), "%s", r->req_vec);
            snprintf(f, sizeof(f), "%s", r->req_fcpe);
            snprintf(idx, sizeof(idx), "%s", r->req_index);
        }
        r->ctrl_cmd = 0;
        pthread_mutex_unlock(&r->ctrl_lock);

        if (cmd == 1) {
            __atomic_store_n(&r->loading, 1, __ATOMIC_RELEASE);
            rvc_load_sync(r, v, c, f, idx, ep);
            pthread_mutex_lock(&r->ctrl_lock);
            int more = (r->ctrl_cmd == 1);
            pthread_mutex_unlock(&r->ctrl_lock);
            if (!more) __atomic_store_n(&r->loading, 0, __ATOMIC_RELEASE);
        } else if (cmd == 2) {
            pthread_mutex_lock(&r->state_lock);
            rvc_release_sessions(r);
            __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&r->state_lock);
            pthread_mutex_lock(&r->ctrl_lock);
            int more = (r->ctrl_cmd == 1);
            pthread_mutex_unlock(&r->ctrl_lock);
            if (!more) __atomic_store_n(&r->loading, 0, __ATOMIC_RELEASE);
        }
    }
    return NULL;
}

static void rvc_init(RvcEngine *r, int use_async) {
    memset(r, 0, sizeof(*r));
    rvc_init_resampler_tables();
    pthread_mutex_init(&r->state_lock, NULL);
    pthread_mutex_init(&r->work_lock, NULL);
    pthread_cond_init(&r->work_cv, NULL);
    pthread_mutex_init(&r->ctrl_lock, NULL);
    pthread_cond_init(&r->ctrl_cv, NULL);
    r->use_async = use_async;
    r->rng = 0x517CC1B7u;
    r->active_chunk_ms = 160;
    r->rvc_sr = 40000;
    r->underrun_env = 1.0;

    const double c0 = 1200.0 * log2(32.7 / 10.0);
    const double c1 = 1200.0 * log2(1975.5 / 10.0);
    for (int i = 0; i < RVC_FCPE_BINS; i++) {
        r->fcpe_cents[i] = c0 + (c1 - c0) * (double)i / (double)(RVC_FCPE_BINS - 1);
    }

    r->w_feats = (float *)calloc((size_t)RVC_MAX_FRAMES * RVC_MAX_DIM, sizeof(float));
    r->w_rnd = (float *)calloc((size_t)512 * RVC_MAX_FRAMES, sizeof(float));
    r->w_slice48 = (float *)calloc(RVC_SLICE48_CAP, sizeof(float));

    if (use_async) {
        r->work_stop = 0;
        if (pthread_create(&r->work_th, NULL, rvc_worker_loop, r) == 0) {
            r->work_started = 1;
        } else {
            r->use_async = 0;
        }
        r->ctrl_stop = 0;
        if (pthread_create(&r->ctrl_th, NULL, rvc_ctrl_loop, r) == 0) {
            r->ctrl_started = 1;
        }
    }
}

/* Non-blocking async load request (safe to call on realtime audio thread) */
static void rvc_request_load_async(RvcEngine *r, const char *voice, const char *vec, const char *fcpe,
                                   const char *index, int ep_pref) {
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    if (!r->ctrl_started) {
        rvc_load_sync(r, voice, vec, fcpe, index, ep_pref);
        return;
    }
    pthread_mutex_lock(&r->work_lock);
    r->reset_gen++;
    r->job_pending = 0;
    __atomic_store_n(&r->job_ready, 0, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&r->work_lock);

    pthread_mutex_lock(&r->ctrl_lock);
    snprintf(r->req_voice, sizeof(r->req_voice), "%s", voice ? voice : "");
    snprintf(r->req_vec, sizeof(r->req_vec), "%s", vec ? vec : "");
    snprintf(r->req_fcpe, sizeof(r->req_fcpe), "%s", fcpe ? fcpe : "");
    snprintf(r->req_index, sizeof(r->req_index), "%s", index ? index : "");
    r->req_ep = ep_pref;
    r->ctrl_cmd = 1;
    __atomic_store_n(&r->loading, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
    pthread_cond_signal(&r->ctrl_cv);
    pthread_mutex_unlock(&r->ctrl_lock);
}

/* Non-blocking async unload request (safe to call on realtime audio thread) */
static void rvc_unload_async(RvcEngine *r) {
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    pthread_mutex_lock(&r->work_lock);
    r->job_pending = 0;
    __atomic_store_n(&r->job_ready, 0, __ATOMIC_RELEASE);
    r->reset_gen++;
    pthread_mutex_unlock(&r->work_lock);

    if (!r->ctrl_started) {
        pthread_mutex_lock(&r->state_lock);
        rvc_release_sessions(r);
        __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
        __atomic_store_n(&r->loading, 0, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&r->state_lock);
        return;
    }
    pthread_mutex_lock(&r->ctrl_lock);
    r->ctrl_cmd = 2;
    pthread_cond_signal(&r->ctrl_cv);
    pthread_mutex_unlock(&r->ctrl_lock);
}

static void rvc_free(RvcEngine *r) {
    pthread_mutex_lock(&r->ctrl_lock);
    int cprev = r->ctrl_started;
    pthread_t cth = r->ctrl_th;
    r->ctrl_stop = 1;
    r->ctrl_started = 0;
    pthread_cond_signal(&r->ctrl_cv);
    pthread_mutex_unlock(&r->ctrl_lock);
    if (cprev) pthread_join(cth, NULL);

    pthread_mutex_lock(&r->work_lock);
    int wprev = r->work_started;
    pthread_t wth = r->work_th;
    r->work_stop = 1;
    r->work_started = 0;
    pthread_cond_signal(&r->work_cv);
    pthread_mutex_unlock(&r->work_lock);
    if (wprev) pthread_join(wth, NULL);

    pthread_mutex_lock(&r->state_lock);
    rvc_release_sessions(r);
    if (r->ort_held) {
        n3k0_ort_release();
        r->ort_held = 0;
    }
    r->api = NULL;
    r->env = NULL;
    r->mem = NULL;
    r->lib = NULL;
    pthread_mutex_unlock(&r->state_lock);

    free(r->w_feats);   r->w_feats = NULL;
    free(r->w_rnd);     r->w_rnd = NULL;
    free(r->w_slice48); r->w_slice48 = NULL;
    pthread_cond_destroy(&r->ctrl_cv);
    pthread_mutex_destroy(&r->ctrl_lock);
    pthread_cond_destroy(&r->work_cv);
    pthread_mutex_destroy(&r->work_lock);
    pthread_mutex_destroy(&r->state_lock);
}

static void rvc_reset_stream(RvcEngine *r) {
    memset(r->aa_hist, 0, sizeof(r->aa_hist));
    r->aa_pos = 0;
    r->dec_phase = 0;
    memset(r->hist16, 0, sizeof(r->hist16));
    r->hop_fill16 = 0;
    r->f0_sub16 = 0;
    memset(r->f0_ring, 0, sizeof(r->f0_ring));
    r->f0_wpos = 0;
    r->out_rpos = 0;
    r->out_count = 0;
    r->primed = 0;
    r->underrun_env = 1.0;
    r->last_rv = 0.0f;
    if (r->use_async && r->work_started) {
        pthread_mutex_lock(&r->work_lock);
        r->job_pending = 0;
        r->job_ready = 0;
        r->reset_gen++;
        pthread_mutex_unlock(&r->work_lock);
    } else {
        memset(r->sola_tail, 0, sizeof(r->sola_tail));
        r->have_sola = 0;
        r->w_rnd_valid = 0;
    }
}

/* Compute exact streaming latency in 48 kHz samples (including ContentVec unpadded CNN offset) */
static int rvc_calc_latency_samples(const RvcEngine *r, int chunk_ms) {
    int qms = rvc_quantize_chunk_ms(chunk_ms);
    int chunk48 = (qms * RVC_SR_OUT) / 1000;
    int right48 = (RVC_CTX_RIGHT_MS * RVC_SR_OUT) / 1000;
    int fir_half = (RVC_FIR_LEN - 1) / 2; /* 15 samples @ 48 kHz */
    return (r->use_async ? 2 * chunk48 : chunk48) + right48 + fir_half + RVC_CVEC_OFFSET48;
}

/* Process one 48 kHz mono block (n == 256).
 * Writes raw unmixed RVC audio to out48[] and per-sample crossfade weight [0..1] to mix_out[].
 * Returns 1 if RVC is actively running/fading (caller should blend using mix_out[i]), 0 if idle. */
static int rvc_process(RvcEngine *r, const float *in48, float *out48, float *mix_out, int n, float cur_viterbi_f0,
                       const RvcCtl *ctl) {
    int ready = __atomic_load_n(&r->ready, __ATOMIC_ACQUIRE);
    if (ready) {
        uint32_t lg = __atomic_load_n(&r->load_gen, __ATOMIC_ACQUIRE);
        if (lg != r->seen_load_gen) {
            r->seen_load_gen = lg;
            rvc_reset_stream(r);
        }
    }
    int active = (ctl->enable && ready);
    int qms = rvc_quantize_chunk_ms(ctl->chunk_ms);
    r->latency_samples = rvc_calc_latency_samples(r, r->active_chunk_ms);

    if (!active && r->mix <= 1e-6) {
        if (r->mix != 0.0 || r->primed || r->hop_fill16 > 0 || r->pending_chunk_ms != 0) {
            r->mix = 0.0;
            r->pending_chunk_ms = 0;
            rvc_reset_stream(r);
        }
        return 0;
    }

    /* Harvest completed async worker output once per 256-sample block so minor jitter
     * never turns into a full-chunk dropout or gets overwritten by the next chunk. */
    if (r->use_async && r->work_started && __atomic_load_n(&r->job_ready, __ATOMIC_ACQUIRE)) {
        pthread_mutex_lock(&r->work_lock);
        if (r->job_ready && r->done_n48 > 0) {
            for (int s = 0; s < r->done_n48; s++) {
                if (r->out_count < RVC_OUT_CAP) {
                    r->out_ring[(r->out_rpos + r->out_count) & RVC_OUT_MASK] = r->done_out48[s];
                    r->out_count++;
                }
            }
            __atomic_store_n(&r->job_ready, 0, __ATOMIC_RELEASE);
            r->primed = 1;
        }
        pthread_mutex_unlock(&r->work_lock);
    }

    /* Smooth fade-out -> reset -> fade-in on live chunk_ms change (no hard click/cut) */
    if (qms != r->active_chunk_ms) {
        if (r->mix <= 1e-6) {
            r->active_chunk_ms = qms;
            r->pending_chunk_ms = 0;
            r->latency_samples = rvc_calc_latency_samples(r, qms);
            rvc_reset_stream(r);
        } else {
            r->pending_chunk_ms = qms;
        }
    } else {
        r->pending_chunk_ms = 0;
    }

    const int use_ms = r->active_chunk_ms;
    const int left16 = (RVC_CTX_LEFT_MS * RVC_SR_IN) / 1000;
    const int chunk16 = (use_ms * RVC_SR_IN) / 1000;
    const int right16 = (RVC_CTX_RIGHT_MS * RVC_SR_IN) / 1000;
    const int win16 = left16 + chunk16 + right16;
    const int chunk48 = (use_ms * RVC_SR_OUT) / 1000;

    for (int i = 0; i < n; i++) {
        float x = isfinite(in48[i]) ? in48[i] : 0.0f;
        r->aa_hist[r->aa_pos] = x;
        if (++r->dec_phase >= 3) {
            r->dec_phase = 0;
            float acc = 0.0f;
            int idx = r->aa_pos;
            for (int k = 0; k < RVC_FIR_LEN; k++) {
                acc += RVC_AA_TAPS[k] * r->aa_hist[idx];
                if (--idx < 0) idx = RVC_FIR_LEN - 1;
            }
            r->hist16[win16 - chunk16 + r->hop_fill16] = acc;
            r->hop_fill16++;

            if (++r->f0_sub16 >= 160) {
                r->f0_sub16 = 0;
                r->f0_ring[r->f0_wpos] = cur_viterbi_f0;
                r->f0_wpos = (r->f0_wpos + 1) & (RVC_F0_RING - 1);
            }

            if (r->hop_fill16 >= chunk16) {
                int n_f0 = win16 / 160;
                if (n_f0 > RVC_MAX_FRAMES) n_f0 = RVC_MAX_FRAMES;
                float wf0[RVC_MAX_FRAMES];
                memset(wf0, 0, sizeof(wf0));
                for (int f = 0; f < n_f0; f++) {
                    int ri = (r->f0_wpos - n_f0 + f) & (RVC_F0_RING - 1);
                    wf0[f] = r->f0_ring[ri];
                }

                if (r->use_async && r->work_started) {
                    pthread_mutex_lock(&r->work_lock);
                    if (r->job_ready && r->done_n48 > 0) {
                        for (int s = 0; s < r->done_n48; s++) {
                            if (r->out_count < RVC_OUT_CAP) {
                                r->out_ring[(r->out_rpos + r->out_count) & RVC_OUT_MASK] = r->done_out48[s];
                                r->out_count++;
                            }
                        }
                        __atomic_store_n(&r->job_ready, 0, __ATOMIC_RELEASE);
                        r->primed = 1;
                    }
                    if (!r->job_pending) {
                        memcpy(r->job_in16, r->hist16, (size_t)win16 * sizeof(float));
                        memcpy(r->job_f0, wf0, sizeof(wf0));
                        r->job_n16 = win16;
                        r->job_chunk_ms = use_ms;
                        r->job_ctl = *ctl;
                        r->job_pending = 1;
                        pthread_cond_signal(&r->work_cv);
                    }
                    pthread_mutex_unlock(&r->work_lock);
                } else {
                    float sync_out[RVC_MAX_CHUNK48];
                    rvc_infer_chunk(r, r->hist16, wf0, win16, use_ms, ctl, sync_out);
                    for (int s = 0; s < chunk48; s++) {
                        if (r->out_count < RVC_OUT_CAP) {
                            r->out_ring[(r->out_rpos + r->out_count) & RVC_OUT_MASK] = sync_out[s];
                            r->out_count++;
                        }
                    }
                    r->primed = 1;
                }
                memmove(r->hist16, r->hist16 + chunk16, (size_t)(win16 - chunk16) * sizeof(float));
                r->hop_fill16 = 0;
            }
        }
        if (++r->aa_pos >= RVC_FIR_LEN) r->aa_pos = 0;

        if (r->out_count > (unsigned)(chunk48 * 2 + 1024)) {
            unsigned drop = r->out_count - (unsigned)chunk48;
            r->out_rpos = (r->out_rpos + drop) & RVC_OUT_MASK;
            r->out_count -= drop;
        }
        float rv = 0.0f;
        if (r->out_count > 0) {
            rv = r->out_ring[r->out_rpos];
            r->out_rpos = (r->out_rpos + 1) & RVC_OUT_MASK;
            r->out_count--;
            r->last_rv = rv;
            /* Soft 4 ms fade-in after any underrun */
            if (r->underrun_env < 1.0) {
                r->underrun_env = fmin(1.0, r->underrun_env + 1.0 / 192.0);
                rv = (float)((double)rv * r->underrun_env);
            }
        } else if (r->primed && r->underrun_env > 0.0) {
            /* Soft 4 ms fade-out on underrun (no hard click to 0) */
            r->underrun_env = fmax(0.0, r->underrun_env - 1.0 / 192.0);
            rv = (float)((double)r->last_rv * r->underrun_env);
        }

        /* Keep Pure DSP live until the first async RVC chunk is actually primed (eliminates ~280 ms mute gap) */
        double tgt = (active && r->primed && r->pending_chunk_ms == 0) ? 1.0 : 0.0;
        r->mix += 0.0025 * (tgt - r->mix);
        if (r->mix < 1e-6 && tgt == 0.0) r->mix = 0.0;
        if (r->mix > 1.0 - 1e-6 && tgt == 1.0) r->mix = 1.0;

        out48[i] = rv;
        mix_out[i] = (float)r->mix;
    }
    return 1;
}

#endif /* N3K0_RVC_ENGINE_H */
