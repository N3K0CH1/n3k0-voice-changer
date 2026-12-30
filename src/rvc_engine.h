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
#elif defined(__linux__)
#include <sys/resource.h>
#include <unistd.h>
#endif
#include <pthread.h>

#include "n3k0_params.h"
#include "dsp_math.h"
#include "ort_shared.h"
#include "n3k0_log.h"
#include "n3k0_wake.h"

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

#define RVC_SR_IN 16000
#define RVC_SR_OUT 48000
#define RVC_CTX_LEFT_MS 480
#define RVC_CTX_RIGHT_MS 60
#define RVC_PAD_RIGHT_MS 40                                                    /* zero-latency mirror pad for clean sola_tail */
#define RVC_PAD_RIGHT16 ((RVC_PAD_RIGHT_MS * RVC_SR_IN) / 1000)                /* 640 */
#define RVC_PAD_RIGHT48 ((RVC_PAD_RIGHT_MS * RVC_SR_OUT) / 1000)               /* 1920 */
#define RVC_MIN_CHUNK_MS 80
#define RVC_MAX_CHUNK_MS 240
#define RVC_MAX_WIN_MS (RVC_CTX_LEFT_MS + RVC_MAX_CHUNK_MS + RVC_CTX_RIGHT_MS) /* 780 ms */
#define RVC_MAX_IN16 ((RVC_MAX_WIN_MS * RVC_SR_IN) / 1000)                     /* 12480 */
#define RVC_MAX_PAD_IN16 (RVC_MAX_IN16 + RVC_PAD_RIGHT16)                      /* 13120 */
#define RVC_MAX_FRAMES 128                                                     /* >= 82 */
#define RVC_MAX_DIM 768
#define RVC_MAX_CHUNK48 ((RVC_MAX_CHUNK_MS * RVC_SR_OUT) / 1000)               /* 11520 */
#define RVC_SOLA_LEN 1152                                                      /* 24 ms @ 48 kHz (silky 80 ms seams) */
#define RVC_SOLA_HALF 576                                                      /* +/- 12 ms search (covers 80 Hz!) */
#define RVC_SOLA_SEARCH (2 * RVC_SOLA_HALF)                                    /* 1152 */
#define RVC_SLICE48_CAP (RVC_MAX_CHUNK48 + RVC_SOLA_LEN + RVC_SOLA_SEARCH + 64)
#define RVC_ACT48_CAP (RVC_MAX_CHUNK48 + RVC_CTX_RIGHT_MS * 48 + 4800)         /* aligned 48k dry for index-free protect */
#define RVC_FIR_LEN N3K0_AA_FIR_LEN
#define RVC_OUT_CAP 32768
#define RVC_OUT_MASK (RVC_OUT_CAP - 1)
#define RVC_F0_RING 256                                                        /* 2.56 s @ 100 Hz */
#define RVC_INDEX_MAX_ROWS 65536
#define RVC_FCPE_BINS 360
#define RVC_CVEC_OFFSET48 600 /* ~12.5 ms unpadded ContentVec CNN center offset @ 48 kHz */

/* Precomputed polyphase 16-tap Blackman-sinc tables (6 phases for 40k->48k, 3 phases for 32k->48k) */
static float g_rvc_sinc40[6][16];
static float g_rvc_sinc32[3][16];
static pthread_once_t g_rvc_sinc_once = PTHREAD_ONCE_INIT;

static void rvc_init_resampler_tables_impl(void) {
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
}

static void rvc_init_resampler_tables(void) {
    pthread_once(&g_rvc_sinc_once, rvc_init_resampler_tables_impl);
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
    double silence_thr;  /* adaptive linear RMS floor (replaces hardcoded 0.0008) */
    double morph;        /* 0.0 .. 1.0 optional dual-voice Persona morphing blend */
    int dsp_preroll_hold;/* 1 = keep RVC mix at 1.0 while Pure-DSP OLA pre-rolls on exit */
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
    int fcpe_in_rank;    /* introspected rank: 2 ([1, N]) or 3 ([1, N, 1]) — fixes Phase 0 B1! */
    int has_fcpe;
    int fcpe_fail_cnt;

    /* Bundled SwiftF0 neural pitch extractor (132 KB ONNX, 2.4 ms CPU, zero extra downloads!) */
    OrtSessionOptions *swift_opts;
    OrtSession *swift_sess;
    int has_swiftf0;
    int swift_fail_cnt;

    OrtSessionOptions *rvc_opts;
    OrtSession *rvc_sess;
    int rvc_out_is_f16;
    int vec_out_is_f16;
    /* Optional secondary RVC voice for real-time dual-voice Persona morphing */
    OrtSessionOptions *rvc2_opts;
    OrtSession *rvc2_sess;
    int rvc2_sr;
    int rvc2_has_f0;
    int rvc2_has_rnd;
    int rvc2_rnd_ch;
    char rvc2_in_phone[64];
    char rvc2_in_plen[64];
    char rvc2_in_pitch[64];
    char rvc2_in_pitchf[64];
    char rvc2_in_ds[64];
    char rvc2_in_rnd[64];
    char rvc2_out_audio[64];
    int has_rvc2;
    float *w_slice48_b;  /* [RVC_SLICE48_CAP] secondary voice slice for morphing */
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

    /* Optional feature index (.npy or FAISS Flat / IVFFlat) */
    float *idx_raw;         /* [idx_rows * idx_dim] */
    float *idx_norm;        /* L2-normalized rows for fast cosine dot */
    int idx_rows;
    int idx_dim;
    float *idx_centroids;   /* [idx_ivf_nlist * idx_dim] IVF coarse quantizer centroids (or NULL) */
    int *idx_ivf_offsets;   /* [idx_ivf_nlist] start row offset in idx_raw/idx_norm */
    int *idx_ivf_counts;    /* [idx_ivf_nlist] row count in each Voronoi list */
    int idx_ivf_nlist;
    int idx_ivf_nprobe;
    int idx_ivf_metric;     /* 0 = inner product, 1 = L2 */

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
    uint32_t ctrl_gen;   /* atomic/monotonic request generation to cancel stale loads */
    char req_voice[1024];
    char req_voice2[1024];
    char req_vec[1024];
    char req_fcpe[1024];
    char req_index[1024];
    int req_ep;

    /* Persistent lock-free SPSC inference worker thread (zero mutex on RT audio thread) */
    pthread_t work_th;
    int work_started; /* atomic */
    int work_stop;    /* atomic */
    N3k0Wake work_wake;
    uint32_t job_seq;          /* atomic: RT increments after filling job_* */
    uint32_t job_consumed_seq; /* atomic: worker updates after copying job_* into local scratch */
    uint32_t reset_gen;        /* atomic */
    uint32_t worker_gen;       /* worker-owned */

    /* Job buffers (wait-free SPSC: RT -> worker -> RT) */
    float job_in16[RVC_MAX_IN16];
    float job_f0[RVC_MAX_FRAMES];
    int job_n16;
    int job_chunk_ms;
    uint32_t job_gen;
    RvcCtl job_ctl;
    float done_out48[2][RVC_MAX_CHUNK48];
    int done_n48[2];
    uint32_t done_gen[2];
    uint32_t done_r; /* atomic: RT consumer cursor */
    uint32_t done_w; /* atomic: worker producer cursor */

    /* Worker-owned scratch & SOLA state */
    float *w_feats;      /* [RVC_MAX_FRAMES * RVC_MAX_DIM] */
    float *w_rnd;        /* [512 * RVC_MAX_FRAMES] rolling phase-coherent flow noise */
    int w_rnd_valid;
    float *w_slice48;    /* [RVC_SLICE48_CAP] resampled active slice only */
    float *w_pad16;      /* [RVC_MAX_PAD_IN16] mirror-padded input for edge-clean ContentVec/RVC */
    N3k0RFFT *morph_rfft;/* lazy-init 1024-pt Real-FFT for phase-coherent spectral-envelope morphing */
    int morph_carrier;   /* hysteresis-latched carrier (0=voice1, 1=voice2) avoids 0.50 chorusing */
    float sola_tail[RVC_SOLA_LEN];
    int have_sola;
    int sola_drift;      /* cumulative SOLA drift for smooth spring-centering */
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
    int prime_started;
    int prime_wait48;    /* async 1-chunk pipeline margin before draining out_ring */
    double mix;          /* smooth 0..1 enable crossfade */
    double underrun_env; /* 0..1 soft 4 ms fade on rare underrun/recovery */
    float last_rv;
    int excess_chunks;   /* consecutive chunks with out_count > chunk48 + 512 */
    float splice_old[288]; /* 6 ms Hann crossfade splice buffer for sticky-latency recovery */
    int splice_pos;
    int splice_len;
    int latency_samples; /* reported total latency in 48 kHz samples */
    float sync_out[RVC_MAX_CHUNK48]; /* heap-resident offline sync chunk buffer (keeps 46 KB off RT stack) */
} RvcEngine;

static double rvc_now_ms(void) {
#ifdef _WIN32
    static int64_t freq_q = 0;
    int64_t f = __atomic_load_n(&freq_q, __ATOMIC_RELAXED);
    if (f == 0) {
        LARGE_INTEGER freq;
        if (QueryPerformanceFrequency(&freq) && freq.QuadPart > 0) {
            f = (int64_t)freq.QuadPart;
            __atomic_store_n(&freq_q, f, __ATOMIC_RELAXED);
        }
    }
    LARGE_INTEGER now;
    QueryPerformanceCounter(&now);
    return f > 0 ? (1000.0 * (double)now.QuadPart / (double)f) : 0.0;
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return 1000.0 * (double)ts.tv_sec + (double)ts.tv_nsec * 1e-6;
#endif
}

static int rvc_quantize_chunk_ms(int ms) {
    return n3k0_quantize_rvc_chunk_ms(ms);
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

/* Native pure-C FAISS binary index loader: supports IndexFlatL2 (IxF2), IndexFlatIP (IxFI),
 * and IndexIVFFlat (IwFl — standard RVC added_IVF*.index files) with zero FAISS/C++ dependency! */
static int rvc_read_exact(FILE *fp, void *dst, size_t n) {
    return fread(dst, 1, n, fp) == n;
}

static int rvc_seek64(FILE *fp, int64_t off, int whence) {
#ifdef _WIN32
    return _fseeki64(fp, off, whence);
#else
    return fseeko(fp, (off_t)off, whence);
#endif
}

static int64_t rvc_tell64(FILE *fp) {
#ifdef _WIN32
    return _ftelli64(fp);
#else
    return (int64_t)ftello(fp);
#endif
}

static int rvc_skip_bytes(FILE *fp, uint64_t count, uint64_t elem_sz, int64_t file_size) {
    if (count == 0) return 1;
    if (elem_sz == 0 || count > (uint64_t)INT64_MAX / elem_sz) return 0;
    uint64_t bytes = count * elem_sz;
    int64_t cur = rvc_tell64(fp);
    if (cur < 0 || file_size < 0 || (uint64_t)cur > (uint64_t)file_size) return 0;
    if (bytes > (uint64_t)(file_size - cur)) return 0;
    return rvc_seek64(fp, (int64_t)bytes, SEEK_CUR) == 0;
}

static int rvc_faiss_skip_flat(FILE *fp, int64_t file_size, int32_t *out_d, int64_t *out_ntotal, float **out_vecs) {
    char fourcc[4];
    if (!rvc_read_exact(fp, fourcc, 4)) return 0;
    if (memcmp(fourcc, "IxF2", 4) != 0 && memcmp(fourcc, "IxFI", 4) != 0 && memcmp(fourcc, "IxFl", 4) != 0)
        return 0;
    int32_t d = 0, metric = 0;
    int64_t ntotal = 0, d1 = 0, d2 = 0;
    uint8_t is_trained = 0;
    uint64_t nfloats = 0;
    if (!rvc_read_exact(fp, &d, 4) || !rvc_read_exact(fp, &ntotal, 8) ||
        !rvc_read_exact(fp, &d1, 8) || !rvc_read_exact(fp, &d2, 8) ||
        !rvc_read_exact(fp, &is_trained, 1) || !rvc_read_exact(fp, &metric, 4) ||
        !rvc_read_exact(fp, &nfloats, 8))
        return 0;
    if (d <= 0 || d > RVC_MAX_DIM || ntotal < 0 || ntotal > 50000000LL ||
        nfloats != (uint64_t)ntotal * (uint64_t)d)
        return 0;
    /* Pre-malloc file-size check: prevent crafted small files from triggering 200+ MB OOM */
    {
        int64_t cur = rvc_tell64(fp);
        if (cur < 0 || file_size < 0 || cur > file_size) return 0;
        uint64_t rem = (uint64_t)(file_size - cur);
        if (nfloats > rem / sizeof(float)) return 0;
    }
    if (out_d) *out_d = d;
    if (out_ntotal) *out_ntotal = ntotal;
    if (out_vecs) {
        size_t stride = (ntotal > RVC_INDEX_MAX_ROWS) ? (size_t)(ntotal / RVC_INDEX_MAX_ROWS + 1) : 1;
        size_t rows_cap = (size_t)((ntotal + (int64_t)stride - 1) / (int64_t)stride);
        if (rows_cap > RVC_INDEX_MAX_ROWS) rows_cap = RVC_INDEX_MAX_ROWS;
        float *buf = (float *)malloc(rows_cap * (size_t)d * sizeof(float));
        float *row = (float *)malloc((size_t)d * sizeof(float));
        if (!buf || !row) {
            free(buf);
            free(row);
            return 0;
        }
        size_t wr = 0;
        for (int64_t i = 0; i < ntotal; i++) {
            if (!rvc_read_exact(fp, row, (size_t)d * sizeof(float))) {
                free(buf);
                free(row);
                return 0;
            }
            if ((size_t)i % stride == 0 && wr < rows_cap) {
                memcpy(buf + wr * (size_t)d, row, (size_t)d * sizeof(float));
                wr++;
            }
        }
        free(row);
        if (out_ntotal) *out_ntotal = (int64_t)wr;
        *out_vecs = buf;
    } else {
        if (!rvc_skip_bytes(fp, nfloats, sizeof(float), file_size)) return 0;
    }
    return 1;
}

typedef struct {
    float *centroids;
    int *offsets;
    int *counts;
    int nlist;
    int nprobe;
    int metric;
} RvcFaissIvf;

static int rvc_load_faiss_index(FILE *fp, int expect_dim, float **out_raw, int *out_rows, RvcFaissIvf *out_ivf) {
    if (out_ivf) memset(out_ivf, 0, sizeof(*out_ivf));
    if (rvc_seek64(fp, 0, SEEK_END) != 0) return 0;
    int64_t file_size = rvc_tell64(fp);
    if (file_size < 16 || rvc_seek64(fp, 0, SEEK_SET) != 0) return 0;
    char fourcc[4];
    if (!rvc_read_exact(fp, fourcc, 4)) return 0;
    if (rvc_seek64(fp, 0, SEEK_SET) != 0) return 0;

    if (memcmp(fourcc, "IxF2", 4) == 0 || memcmp(fourcc, "IxFI", 4) == 0 || memcmp(fourcc, "IxFl", 4) == 0) {
        int32_t d = 0;
        int64_t n = 0;
        float *vecs = NULL;
        if (!rvc_faiss_skip_flat(fp, file_size, &d, &n, &vecs) || d != expect_dim || n <= 0) {
            free(vecs);
            return 0;
        }
        *out_raw = vecs;
        *out_rows = (int)n;
        return 1;
    }
    if (memcmp(fourcc, "IwFl", 4) != 0) return 0;

    /* IndexIVFFlat ("IwFl") */
    int32_t d = 0, metric = 0;
    int64_t ntotal = 0, d1 = 0, d2 = 0, nlist = 0, nprobe = 0;
    uint8_t is_trained = 0;
    if (!rvc_read_exact(fp, fourcc, 4) || !rvc_read_exact(fp, &d, 4) || !rvc_read_exact(fp, &ntotal, 8) ||
        !rvc_read_exact(fp, &d1, 8) || !rvc_read_exact(fp, &d2, 8) || !rvc_read_exact(fp, &is_trained, 1) ||
        !rvc_read_exact(fp, &metric, 4) || !rvc_read_exact(fp, &nlist, 8) || !rvc_read_exact(fp, &nprobe, 8))
        return 0;
    if (d != expect_dim || ntotal <= 0 || ntotal > 50000000LL || nlist <= 0 || nlist > 1000000) return 0;

    /* Load coarse quantizer (IndexFlat) centroids for fast Voronoi cluster probing */
    int32_t q_d = 0;
    int64_t q_n = 0;
    float *q_centroids = NULL;
    int want_ivf = (out_ivf != NULL && nlist >= 2 && nlist <= 65536);
    if (!rvc_faiss_skip_flat(fp, file_size, &q_d, &q_n, want_ivf ? &q_centroids : NULL)) {
        free(q_centroids);
        return 0;
    }
    if (want_ivf && (q_d != d || q_n != nlist || !q_centroids)) {
        free(q_centroids);
        q_centroids = NULL;
        want_ivf = 0;
    }

    /* Skip DirectMap (type byte + array + optional hashtable) */
    uint8_t dm_type = 0;
    uint64_t dm_sz = 0;
    if (!rvc_read_exact(fp, &dm_type, 1) || !rvc_read_exact(fp, &dm_sz, 8)) { free(q_centroids); return 0; }
    if (!rvc_skip_bytes(fp, dm_sz, sizeof(int64_t), file_size)) { free(q_centroids); return 0; }
    if (dm_type == 2) {
        uint64_t ht_sz = 0;
        if (!rvc_read_exact(fp, &ht_sz, 8)) { free(q_centroids); return 0; }
        if (!rvc_skip_bytes(fp, ht_sz, 2u * sizeof(int64_t), file_size)) { free(q_centroids); return 0; }
    }

    /* ArrayInvertedLists ("ilar") */
    char il_cc[4], lt_cc[4];
    int64_t il_nlist = 0, code_size = 0;
    if (!rvc_read_exact(fp, il_cc, 4) || memcmp(il_cc, "ilar", 4) != 0 ||
        !rvc_read_exact(fp, &il_nlist, 8) || !rvc_read_exact(fp, &code_size, 8) ||
        !rvc_read_exact(fp, lt_cc, 4)) {
        free(q_centroids);
        return 0;
    }
    if (il_nlist != nlist || code_size != (int64_t)d * (int64_t)sizeof(float)) {
        free(q_centroids);
        return 0;
    }

    uint64_t *sizes = (uint64_t *)calloc((size_t)nlist, sizeof(uint64_t));
    if (!sizes) { free(q_centroids); return 0; }
    if (memcmp(lt_cc, "full", 4) == 0) {
        uint64_t nsz = 0;
        if (!rvc_read_exact(fp, &nsz, 8) || nsz != (uint64_t)nlist ||
            !rvc_read_exact(fp, sizes, (size_t)nlist * sizeof(uint64_t))) {
            free(sizes); free(q_centroids);
            return 0;
        }
    } else if (memcmp(lt_cc, "sprs", 4) == 0) {
        uint64_t np = 0;
        if (!rvc_read_exact(fp, &np, 8) || (np & 1u) != 0 || np > 2u * (uint64_t)nlist) {
            free(sizes); free(q_centroids);
            return 0;
        }
        for (uint64_t i = 0; i < np / 2; i++) {
            uint64_t lid = 0, lsz = 0;
            if (!rvc_read_exact(fp, &lid, 8) || !rvc_read_exact(fp, &lsz, 8)) {
                free(sizes); free(q_centroids);
                return 0;
            }
            if (lid < (uint64_t)nlist) sizes[lid] = lsz;
        }
    } else {
        free(sizes); free(q_centroids);
        return 0;
    }

    uint64_t total_vecs = 0;
    for (int64_t i = 0; i < nlist; i++) {
        if (sizes[i] > 50000000ULL || total_vecs > 50000000ULL - sizes[i]) {
            free(sizes); free(q_centroids);
            return 0;
        }
        total_vecs += sizes[i];
    }
    if (total_vecs == 0) { free(sizes); free(q_centroids); return 0; }
    /* Pre-malloc file-size check: verify remaining file actually holds declared vector + ID payload */
    {
        int64_t cur = rvc_tell64(fp);
        uint64_t per_vec_bytes = (uint64_t)d * sizeof(float) + sizeof(int64_t);
        if (cur < 0 || file_size < 0 || cur > file_size ||
            total_vecs > (uint64_t)(file_size - cur) / per_vec_bytes) {
            free(sizes); free(q_centroids);
            return 0;
        }
    }

    size_t stride = (total_vecs > RVC_INDEX_MAX_ROWS) ? (size_t)(total_vecs / RVC_INDEX_MAX_ROWS + 1) : 1;
    size_t cap = (size_t)(total_vecs / stride + 16);
    if (cap > RVC_INDEX_MAX_ROWS) cap = RVC_INDEX_MAX_ROWS;
    float *buf = (float *)malloc(cap * (size_t)d * sizeof(float));
    float *row = (float *)malloc((size_t)d * sizeof(float));
    int *ivf_off = want_ivf ? (int *)calloc((size_t)nlist, sizeof(int)) : NULL;
    int *ivf_cnt = want_ivf ? (int *)calloc((size_t)nlist, sizeof(int)) : NULL;
    if (!buf || !row || (want_ivf && (!ivf_off || !ivf_cnt))) {
        free(sizes); free(buf); free(row); free(q_centroids); free(ivf_off); free(ivf_cnt);
        return 0;
    }
    size_t wr = 0;
    uint64_t seen = 0;
    for (int64_t l = 0; l < nlist; l++) {
        uint64_t sz = sizes[l];
        size_t list_start = wr;
        if (sz == 0) continue;
        for (uint64_t j = 0; j < sz; j++) {
            if (!rvc_read_exact(fp, row, (size_t)d * sizeof(float))) {
                free(sizes); free(buf); free(row); free(q_centroids); free(ivf_off); free(ivf_cnt);
                return 0;
            }
            if ((seen % stride) == 0 && wr < cap) {
                memcpy(buf + wr * (size_t)d, row, (size_t)d * sizeof(float));
                wr++;
            }
            seen++;
        }
        if (want_ivf) {
            ivf_off[l] = (int)list_start;
            ivf_cnt[l] = (int)(wr - list_start);
        }
        /* Skip int64 vector IDs for this list */
        if (!rvc_skip_bytes(fp, sz, sizeof(int64_t), file_size)) {
            free(sizes); free(buf); free(row); free(q_centroids); free(ivf_off); free(ivf_cnt);
            return 0;
        }
    }
    free(sizes);
    free(row);
    if (wr == 0) { free(buf); free(q_centroids); free(ivf_off); free(ivf_cnt); return 0; }
    *out_raw = buf;
    *out_rows = (int)wr;
    if (want_ivf && out_ivf) {
        for (int64_t i = 0; i < nlist * (int64_t)d; i++) {
            if (!isfinite(q_centroids[i])) q_centroids[i] = 0.0f;
        }
        out_ivf->centroids = q_centroids;
        out_ivf->offsets = ivf_off;
        out_ivf->counts = ivf_cnt;
        out_ivf->nlist = (int)nlist;
        int np_eff = (int)(nprobe > 0 ? nprobe : 8);
        if (np_eff < 8) np_eff = 8;
        if (np_eff > 32) np_eff = 32;
        if (np_eff > (int)nlist) np_eff = (int)nlist;
        out_ivf->nprobe = np_eff;
        out_ivf->metric = (metric == 0) ? 0 : 1;
    } else {
        free(q_centroids); free(ivf_off); free(ivf_cnt);
    }
    return 1;
}

static void rvc_free_index(RvcEngine *r) {
    free(r->idx_raw);       r->idx_raw = NULL;
    free(r->idx_norm);      r->idx_norm = NULL;
    free(r->idx_centroids); r->idx_centroids = NULL;
    free(r->idx_ivf_offsets); r->idx_ivf_offsets = NULL;
    free(r->idx_ivf_counts);  r->idx_ivf_counts = NULL;
    r->idx_rows = 0;
    r->idx_dim = 0;
    r->idx_ivf_nlist = 0;
    r->idx_ivf_nprobe = 0;
    r->idx_ivf_metric = 1;
}

/* Pure-C feature index loader: supports NumPy .npy (float32/float16) AND native FAISS .index (Flat / IVFFlat)! */
static int rvc_load_npy_index(RvcEngine *r, const char *path, int expect_dim) {
    rvc_free_index(r);
    if (!path || !path[0]) return 0;

    FILE *fp = n3k0_ort_fopen_ro(path);
    if (!fp) {
        n3k0_logf(N3K0_LOG_WARN, "RVC index not found: %s", path);
        return 0;
    }
    unsigned char hdr[12];
    if (fread(hdr, 1, 10, fp) != 10) {
        fclose(fp);
        return 0;
    }
    /* Auto-detect native FAISS .index (IxF2 / IxFI / IwFl) vs NumPy .npy (\x93NUMPY) */
    if (memcmp(hdr, "\x93NUMPY", 6) != 0) {
        float *raw = NULL;
        int frows = 0;
        RvcFaissIvf ivf;
        int fok = rvc_load_faiss_index(fp, expect_dim, &raw, &frows, &ivf);
        fclose(fp);
        if (!fok || !raw || frows <= 0) {
            free(ivf.centroids); free(ivf.offsets); free(ivf.counts);
            n3k0_logf(N3K0_LOG_WARN, "RVC index unsupported format: %s", path);
            return 0;
        }
        float *norm = (float *)malloc((size_t)frows * (size_t)expect_dim * sizeof(float));
        if (!norm) {
            free(raw); free(ivf.centroids); free(ivf.offsets); free(ivf.counts);
            return 0;
        }
        for (int i = 0; i < frows; i++) {
            float *src = raw + (size_t)i * (size_t)expect_dim;
            float *dst = norm + (size_t)i * (size_t)expect_dim;
            double s = 0.0;
            for (int d = 0; d < expect_dim; d++) {
                if (!isfinite(src[d])) src[d] = 0.0f;
                s += (double)src[d] * (double)src[d];
            }
            float inv = (float)(1.0 / sqrt(s + 1e-12));
            for (int d = 0; d < expect_dim; d++) dst[d] = src[d] * inv;
        }
        r->idx_raw = raw;
        r->idx_norm = norm;
        r->idx_rows = frows;
        r->idx_dim = expect_dim;
        r->idx_centroids = ivf.centroids;
        r->idx_ivf_offsets = ivf.offsets;
        r->idx_ivf_counts = ivf.counts;
        r->idx_ivf_nlist = ivf.nlist;
        r->idx_ivf_nprobe = ivf.nprobe;
        r->idx_ivf_metric = ivf.metric;
        n3k0_logf(N3K0_LOG_INFO, "RVC FAISS index loaded natively: %d x %d (ivf=%d, nprobe=%d) (%s)",
                  frows, expect_dim, ivf.nlist, ivf.nprobe, path);
        return 1;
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
    if ((!is_f32 && !is_f16) || !c_order || rows <= 0 || rows > 50000000L || cols != expect_dim) {
        n3k0_logf(N3K0_LOG_WARN, "RVC index unsupported format (rows=%ld cols=%ld expect_dim=%d)", rows, cols, expect_dim);
        fclose(fp);
        return 0;
    }
    /* Pre-malloc file-size check: reject crafted .npy headers claiming more bytes than remain in file */
    {
        int64_t data_off = rvc_tell64(fp);
        if (data_off < 0 || rvc_seek64(fp, 0, SEEK_END) != 0) { fclose(fp); return 0; }
        int64_t file_sz = rvc_tell64(fp);
        if (file_sz < data_off || rvc_seek64(fp, data_off, SEEK_SET) != 0) { fclose(fp); return 0; }
        uint64_t rem = (uint64_t)(file_sz - data_off);
        uint64_t elem_sz = is_f32 ? sizeof(float) : sizeof(uint16_t);
        uint64_t row_bytes = (uint64_t)cols * elem_sz;
        if (row_bytes == 0 || (uint64_t)rows > rem / row_bytes) {
            n3k0_logf(N3K0_LOG_WARN, "RVC .npy index truncated (declared %ldx%ld exceeds remaining bytes)", rows, cols);
            fclose(fp);
            return 0;
        }
    }
    long total_rows = rows;
    size_t stride = (total_rows > RVC_INDEX_MAX_ROWS) ? (size_t)(total_rows / RVC_INDEX_MAX_ROWS + 1) : 1;
    rows = (long)(((uint64_t)total_rows + (uint64_t)stride - 1u) / (uint64_t)stride);
    if (rows > RVC_INDEX_MAX_ROWS) rows = RVC_INDEX_MAX_ROWS;
    size_t elems = (size_t)rows * (size_t)cols;
    float *raw = (float *)malloc(elems * sizeof(float));
    float *norm = (float *)malloc(elems * sizeof(float));
    if (!raw || !norm) {
        free(raw); free(norm); fclose(fp);
        return 0;
    }
    int ok = 1;
    if (stride == 1) {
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
    } else {
        size_t elem_sz = is_f32 ? sizeof(float) : sizeof(uint16_t);
        int64_t skip_bytes = (int64_t)(stride - 1) * (int64_t)cols * (int64_t)elem_sz;
        uint16_t *tmp16 = is_f32 ? NULL : (uint16_t *)malloc((size_t)cols * sizeof(uint16_t));
        if (!is_f32 && !tmp16) ok = 0;
        for (long r_i = 0; ok && r_i < rows; r_i++) {
            float *dst = raw + (size_t)r_i * (size_t)cols;
            if (is_f32) {
                if (fread(dst, sizeof(float), (size_t)cols, fp) != (size_t)cols) { ok = 0; break; }
            } else {
                if (fread(tmp16, sizeof(uint16_t), (size_t)cols, fp) != (size_t)cols) { ok = 0; break; }
                for (long d = 0; d < cols; d++) dst[d] = rvc_f16_to_f32(tmp16[d]);
            }
            if (r_i + 1 < rows && rvc_seek64(fp, skip_bytes, SEEK_CUR) != 0) { ok = 0; break; }
        }
        free(tmp16);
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
    n3k0_logf(N3K0_LOG_INFO, "RVC index loaded: %ld x %ld (%s)", rows, cols, path);
    return 1;
}

static void rvc_release_sessions(RvcEngine *r) {
    if (r->api) {
        if (r->rvc_sess)   { r->api->ReleaseSession(r->rvc_sess); r->rvc_sess = NULL; }
        if (r->rvc_opts)   { r->api->ReleaseSessionOptions(r->rvc_opts); r->rvc_opts = NULL; }
        if (r->rvc2_sess)  { r->api->ReleaseSession(r->rvc2_sess); r->rvc2_sess = NULL; }
        if (r->rvc2_opts)  { r->api->ReleaseSessionOptions(r->rvc2_opts); r->rvc2_opts = NULL; }
        if (r->fcpe_sess)  { r->api->ReleaseSession(r->fcpe_sess); r->fcpe_sess = NULL; }
        if (r->fcpe_opts)  { r->api->ReleaseSessionOptions(r->fcpe_opts); r->fcpe_opts = NULL; }
        if (r->swift_sess) { r->api->ReleaseSession(r->swift_sess); r->swift_sess = NULL; }
        if (r->swift_opts) { r->api->ReleaseSessionOptions(r->swift_opts); r->swift_opts = NULL; }
        if (r->vec_sess)   { r->api->ReleaseSession(r->vec_sess); r->vec_sess = NULL; }
        if (r->vec_opts)   { r->api->ReleaseSessionOptions(r->vec_opts); r->vec_opts = NULL; }
    }
    rvc_free_index(r);
    r->has_fcpe = 0;
    r->has_swiftf0 = 0;
    r->has_rvc2 = 0;
    r->rvc2_sr = 40000;
    r->rvc2_has_f0 = 0;
    r->rvc2_has_rnd = 0;
    r->rvc2_rnd_ch = 192;
    r->fcpe_fail_cnt = 0;
    r->rvc_out_is_f16 = 0;
    r->vec_out_is_f16 = 0;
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

/* Validate mono float32 or float16 RVC output tensor and return total sample count (0 if invalid). */
static size_t rvc_validate_audio_tensor(const OrtApi *api, const OrtValue *t, int *is_f16_out) {
    if (is_f16_out) *is_f16_out = 0;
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
    if (!st && (et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT || et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16)) {
        if (is_f16_out) *is_f16_out = (et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16);
        st = api->GetDimensionsCount(oi, &nd);
        if (!st && nd >= 1 && nd <= 4) {
            st = api->GetDimensions(oi, dims, nd);
            if (!st) {
                int mono_ok = 1;
                for (size_t i = 0; i + 1 < nd; i++) {
                    if (dims[i] != 1) mono_ok = 0;
                }
                if (mono_ok && dims[nd - 1] > 0 && dims[nd - 1] <= 480000) {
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
                OrtStatus *s_et = api->GetTensorElementType(tsi, &et);
                OrtStatus *s_nd = (!s_et && (et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT || et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16))
                                      ? api->GetDimensionsCount(tsi, &nd)
                                      : NULL;
                if (!s_et && !s_nd &&
                    (et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT || et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16) &&
                    nd == 3) {
                    int64_t dims[3] = {0};
                    OrtStatus *s_dm = api->GetDimensions(tsi, dims, nd);
                    if (!s_dm && dims[0] == 1 && dims[1] > 0 && dims[1] <= 65536 &&
                        dims[2] > 0 && dims[2] <= RVC_MAX_DIM) {
                        r->vec_dim = (int)dims[2];
                        r->vec_out_is_f16 = (et == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16);
                        vec_ok = 1;
                    }
                    rvc_consume_st(api, s_dm);
                }
                rvc_consume_st(api, s_nd);
                rvc_consume_st(api, s_et);
                api->ReleaseTensorTypeAndShapeInfo(tsi);
            } else {
                rvc_consume_st(api, s2);
            }
        } else if (st) {
            n3k0_logf(N3K0_LOG_WARN, "ContentVec warmup failed: %s", api->GetErrorMessage(st));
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
                            n3k0_logf(N3K0_LOG_WARN,
                                      "RVC feature dim mismatch: voice expects %lld, ContentVec outputs %d",
                                      (long long)dims[2], r->vec_dim);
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
        n3k0_logf(N3K0_LOG_WARN, "RVC model missing required inputs (phone/phone_lengths/ds)");
        return 0;
    }

    /* Warmup dummy pass (T=62 frames = 620 ms, matching live shape for DirectML/CUDA shader pre-compile!) */
    const int T = 62;
    float *dummy_phone = (float *)calloc((size_t)(T * RVC_MAX_DIM), sizeof(float));
    int64_t plen = T, ds = 0;
    int64_t pitch[64];
    float pitchf[64];
    for (int i = 0; i < T; i++) { pitch[i] = 100; pitchf[i] = 200.0f; }
    float *dummy_rnd = (float *)calloc((size_t)(512 * T), sizeof(float));
    if (!dummy_phone || !dummy_rnd) {
        free(dummy_phone);
        free(dummy_rnd);
        return 0;
    }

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
        int out_f16 = 0;
        size_t out_n = rvc_validate_audio_tensor(api, out_t, &out_f16);
        double spf = (double)out_n / (double)T;
        if (out_n >= 1024u && spf >= 240.0 && spf <= 640.0) {
            r->rvc_out_is_f16 = out_f16;
            if (spf >= 440.0) r->rvc_sr = 48000;
            else if (spf >= 360.0) r->rvc_sr = 40000;
            else r->rvc_sr = 32000;
            ok = 1;
        } else {
            n3k0_logf(N3K0_LOG_WARN, "RVC model output shape invalid (samples=%lu, spf=%.1f)", (unsigned long)out_n, spf);
        }
    } else if (st) {
        n3k0_logf(N3K0_LOG_WARN, "RVC warmup failed: %s", api->GetErrorMessage(st));
        api->ReleaseStatus(st);
    }
    for (int i = 0; i < ni; i++) if (in_vals[i]) api->ReleaseValue(in_vals[i]);
    if (out_t) api->ReleaseValue(out_t);
    free(dummy_phone);
    free(dummy_rnd);
    return ok;
}

/* Warmup FCPE session with exact introspected input rank (rank 2 or 3 — fixes Phase 0 B1!) */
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
    r->fcpe_in_rank = 2;
    OrtTypeInfo *ti = NULL;
    if ((st = api->SessionGetInputTypeInfo(r->fcpe_sess, 0, &ti)) == NULL && ti) {
        const OrtTensorTypeAndShapeInfo *tsi = NULL;
        OrtStatus *s2 = api->CastTypeInfoToTensorInfo(ti, &tsi);
        if (!s2 && tsi) {
            size_t nd = 0;
            OrtStatus *s3 = api->GetDimensionsCount(tsi, &nd);
            if (!s3 && (nd == 2 || nd == 3)) r->fcpe_in_rank = (int)nd;
            rvc_consume_st(api, s3);
        }
        rvc_consume_st(api, s2);
        api->ReleaseTypeInfo(ti);
    } else {
        rvc_consume_st(api, st);
    }

    float dummy[1600];
    memset(dummy, 0, sizeof(dummy));
    int64_t sh2[2] = {1, 1600};
    int64_t sh3[3] = {1, 1600, 1};
    OrtValue *fin = NULL, *fout = NULL;
    const char *in_nm[1] = {r->fcpe_in_name};
    const char *out_nm[1] = {r->fcpe_out_name};
    st = api->CreateTensorWithDataAsOrtValue(r->mem, dummy, sizeof(dummy),
                                             r->fcpe_in_rank == 3 ? sh3 : sh2,
                                             (size_t)(r->fcpe_in_rank == 3 ? 3 : 2),
                                             ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &fin);
    if (!st && fin) {
        st = api->Run(r->fcpe_sess, NULL, in_nm, (const OrtValue *const *)&fin, 1, out_nm, 1, &fout);
    }
    int ok = (!st && fout != NULL);
    if (st) {
        n3k0_logf(N3K0_LOG_WARN, "FCPE warmup failed: %s", api->GetErrorMessage(st));
        api->ReleaseStatus(st);
    }
    if (fin) api->ReleaseValue(fin);
    if (fout) api->ReleaseValue(fout);
    return ok;
}

/* Load bundled SwiftF0 (132 KB MIT ONNX, 2.4 ms CPU) as zero-download default neural pitch tracker */
static void rvc_try_load_swiftf0(RvcEngine *r) {
    if (!r->api || !r->env || !r->mem) return;
    char spath[1024];
    if (n3k0_find_asset("assets/models/swiftf0.onnx", spath, sizeof(spath)) != 0) return;
    OrtStatus *st = r->api->CreateSessionOptions(&r->swift_opts);
    if (st) { r->api->ReleaseStatus(st); return; }
    n3k0_ort_configure_options(r->api, r->lib, r->swift_opts, N3K0_EP_CPU, 1);
    st = n3k0_ort_create_session_utf8(r->api, r->env, spath, r->swift_opts, &r->swift_sess);
    if (st || !r->swift_sess) {
        if (st) r->api->ReleaseStatus(st);
        if (r->swift_opts) { r->api->ReleaseSessionOptions(r->swift_opts); r->swift_opts = NULL; }
        return;
    }
    /* Warmup & tensor-schema validation (accepts both float64 and float32 pitch output) */
    float warm_audio[1024];
    memset(warm_audio, 0, sizeof(warm_audio));
    int64_t ash[2] = {1, 1024};
    float fmin_v = 50.0f, fmax_v = 1000.0f;
    OrtValue *s_ins[3] = {NULL, NULL, NULL};
    OrtValue *s_outs[2] = {NULL, NULL};
    OrtStatus *ws = r->api->CreateTensorWithDataAsOrtValue(r->mem, warm_audio, sizeof(warm_audio), ash, 2,
                                                           ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &s_ins[0]);
    if (!ws) ws = r->api->CreateTensorWithDataAsOrtValue(r->mem, &fmin_v, sizeof(float), NULL, 0,
                                                         ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &s_ins[1]);
    if (!ws) ws = r->api->CreateTensorWithDataAsOrtValue(r->mem, &fmax_v, sizeof(float), NULL, 0,
                                                         ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &s_ins[2]);
    static const char *s_in_nm[3] = {"audio", "fmin", "fmax"};
    static const char *s_out_nm[2] = {"pitch", "confidence"};
    if (!ws) ws = r->api->Run(r->swift_sess, NULL, s_in_nm, (const OrtValue *const *)s_ins, 3, s_out_nm, 2, s_outs);
    int warm_ok = 0;
    if (!ws && s_outs[0] && s_outs[1]) {
        OrtTensorTypeAndShapeInfo *pi = NULL, *ci = NULL;
        ONNXTensorElementDataType pet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
        ONNXTensorElementDataType cet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
        OrtStatus *sp0 = r->api->GetTensorTypeAndShape(s_outs[0], &pi);
        OrtStatus *sp1 = sp0 ? NULL : r->api->GetTensorTypeAndShape(s_outs[1], &ci);
        OrtStatus *se0 = (!sp0 && !sp1 && pi) ? r->api->GetTensorElementType(pi, &pet) : NULL;
        OrtStatus *se1 = (!sp0 && !sp1 && !se0 && ci) ? r->api->GetTensorElementType(ci, &cet) : NULL;
        if (!sp0 && !sp1 && !se0 && !se1 && pi && ci &&
            (pet == ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE || pet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) &&
            cet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) {
            warm_ok = 1;
        }
        rvc_consume_st(r->api, sp0);
        rvc_consume_st(r->api, sp1);
        rvc_consume_st(r->api, se0);
        rvc_consume_st(r->api, se1);
        if (pi) r->api->ReleaseTensorTypeAndShapeInfo(pi);
        if (ci) r->api->ReleaseTensorTypeAndShapeInfo(ci);
    }
    if (ws) r->api->ReleaseStatus(ws);
    for (int i = 0; i < 3; i++) if (s_ins[i]) r->api->ReleaseValue(s_ins[i]);
    for (int i = 0; i < 2; i++) if (s_outs[i]) r->api->ReleaseValue(s_outs[i]);
    if (!warm_ok) {
        r->api->ReleaseSession(r->swift_sess);
        r->swift_sess = NULL;
        if (r->swift_opts) { r->api->ReleaseSessionOptions(r->swift_opts); r->swift_opts = NULL; }
        r->has_swiftf0 = 0;
        return;
    }
    r->swift_fail_cnt = 0;
    r->has_swiftf0 = 1;
}

static int rvc_inspect_voice2(RvcEngine *r) {
    if (!r->rvc2_sess || !r->api || !r->mem) return 0;
    const OrtApi *api = r->api;
    OrtAllocator *alloc = NULL;
    OrtStatus *st = api->GetAllocatorWithDefaultOptions(&alloc);
    if (st || !alloc) { rvc_consume_st(api, st); return 0; }
    r->rvc2_in_phone[0] = r->rvc2_in_plen[0] = r->rvc2_in_pitch[0] = '\0';
    r->rvc2_in_pitchf[0] = r->rvc2_in_ds[0] = r->rvc2_in_rnd[0] = r->rvc2_out_audio[0] = '\0';
    r->rvc2_has_f0 = 0; r->rvc2_has_rnd = 0; r->rvc2_rnd_ch = 192;
    size_t nin = 0;
    if ((st = api->SessionGetInputCount(r->rvc2_sess, &nin)) != NULL || nin < 3) {
        rvc_consume_st(api, st);
        return 0;
    }
    char first_in[64] = {0};
    int phone_idx = -1;
    for (size_t i = 0; i < nin; i++) {
        char *nm = NULL;
        if ((st = api->SessionGetInputName(r->rvc2_sess, i, alloc, &nm)) != NULL || !nm) {
            rvc_consume_st(api, st);
            continue;
        }
        if (i == 0) snprintf(first_in, sizeof(first_in), "%s", nm);
        if (rvc_str_ieq(nm, "phone") || rvc_str_ieq(nm, "feats")) { snprintf(r->rvc2_in_phone, sizeof(r->rvc2_in_phone), "%s", nm); phone_idx = (int)i; }
        else if (rvc_str_ieq(nm, "phone_lengths") || rvc_str_ieq(nm, "p_len") || rvc_str_ieq(nm, "lengths")) snprintf(r->rvc2_in_plen, sizeof(r->rvc2_in_plen), "%s", nm);
        else if (rvc_str_ieq(nm, "pitch") || rvc_str_ieq(nm, "pitch_coarse")) { snprintf(r->rvc2_in_pitch, sizeof(r->rvc2_in_pitch), "%s", nm); r->rvc2_has_f0 = 1; }
        else if (rvc_str_ieq(nm, "pitchf") || rvc_str_ieq(nm, "nsff0")) { snprintf(r->rvc2_in_pitchf, sizeof(r->rvc2_in_pitchf), "%s", nm); r->rvc2_has_f0 = 1; }
        else if (rvc_str_ieq(nm, "ds") || rvc_str_ieq(nm, "sid")) snprintf(r->rvc2_in_ds, sizeof(r->rvc2_in_ds), "%s", nm);
        else if (rvc_str_ieq(nm, "rnd")) {
            snprintf(r->rvc2_in_rnd, sizeof(r->rvc2_in_rnd), "%s", nm);
            r->rvc2_has_rnd = 1;
            OrtTypeInfo *ti = NULL;
            OrtStatus *s1 = api->SessionGetInputTypeInfo(r->rvc2_sess, i, &ti);
            if (!s1 && ti) {
                const OrtTensorTypeAndShapeInfo *tsi = NULL;
                OrtStatus *s2 = api->CastTypeInfoToTensorInfo(ti, &tsi);
                if (!s2 && tsi) {
                    size_t nd = 0;
                    OrtStatus *s3 = api->GetDimensionsCount(tsi, &nd);
                    if (!s3 && nd == 3) {
                        int64_t dims[3] = {0};
                        OrtStatus *s4 = api->GetDimensions(tsi, dims, 3);
                        if (!s4 && dims[1] > 0 && dims[1] <= 512) r->rvc2_rnd_ch = (int)dims[1];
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
    if (!r->rvc2_in_phone[0] && first_in[0] &&
        !rvc_str_ieq(first_in, r->rvc2_in_plen) && !rvc_str_ieq(first_in, r->rvc2_in_pitch) &&
        !rvc_str_ieq(first_in, r->rvc2_in_pitchf) && !rvc_str_ieq(first_in, r->rvc2_in_ds) &&
        !rvc_str_ieq(first_in, r->rvc2_in_rnd)) {
        snprintf(r->rvc2_in_phone, sizeof(r->rvc2_in_phone), "%s", first_in);
        phone_idx = 0;
    }
    /* Verify feature dim of voice2 matches ContentVec vec_dim */
    if (phone_idx >= 0) {
        OrtTypeInfo *ti = NULL;
        OrtStatus *s1 = api->SessionGetInputTypeInfo(r->rvc2_sess, (size_t)phone_idx, &ti);
        int dim_ok = 1;
        if (!s1 && ti) {
            const OrtTensorTypeAndShapeInfo *tsi = NULL;
            OrtStatus *s2 = api->CastTypeInfoToTensorInfo(ti, &tsi);
            if (!s2 && tsi) {
                size_t nd = 0;
                OrtStatus *s3 = api->GetDimensionsCount(tsi, &nd);
                if (!s3 && nd == 3) {
                    int64_t dims[3] = {0};
                    OrtStatus *s4 = api->GetDimensions(tsi, dims, 3);
                    if (!s4 && dims[2] > 0 && dims[2] != r->vec_dim) {
                        n3k0_logf(N3K0_LOG_WARN, "RVC morph voice2 feature dim mismatch (expected %d, got %lld)",
                                  r->vec_dim, (long long)dims[2]);
                        dim_ok = 0;
                    }
                    rvc_consume_st(api, s4);
                }
                rvc_consume_st(api, s3);
            }
            rvc_consume_st(api, s2);
            api->ReleaseTypeInfo(ti);
        }
        rvc_consume_st(api, s1);
        if (!dim_ok) return 0;
    }
    char *onm = NULL;
    if ((st = api->SessionGetOutputName(r->rvc2_sess, 0, alloc, &onm)) == NULL && onm) {
        snprintf(r->rvc2_out_audio, sizeof(r->rvc2_out_audio), "%s", onm);
        rvc_alloc_free(api, alloc, onm);
    } else {
        rvc_consume_st(api, st);
        snprintf(r->rvc2_out_audio, sizeof(r->rvc2_out_audio), "audio");
    }
    if (!r->rvc2_in_phone[0] || !r->rvc2_in_plen[0] || !r->rvc2_in_ds[0]) return 0;

    /* Run lightweight warmup inference to validate GPU EP support and detect native sample rate */
    const int Tw = 8;
    float *w_ph = (float *)calloc((size_t)(Tw * r->vec_dim), sizeof(float));
    float *w_rn = r->rvc2_has_rnd ? (float *)calloc((size_t)(r->rvc2_rnd_ch * Tw), sizeof(float)) : NULL;
    int64_t w_plen = Tw, w_ds = 0;
    int64_t w_pc[8] = {100, 100, 100, 100, 100, 100, 100, 100};
    float w_pf[8] = {200.f, 200.f, 200.f, 200.f, 200.f, 200.f, 200.f, 200.f};
    if (!w_ph || (r->rvc2_has_rnd && !w_rn)) { free(w_ph); free(w_rn); return 0; }
    OrtValue *ins[6] = {NULL};
    const char *inms[6] = {NULL};
    int ni = 0;
    int64_t sh_ph[3] = {1, Tw, r->vec_dim}, sh_1[1] = {1}, sh_p[2] = {1, Tw};
    OrtStatus *ws = api->CreateTensorWithDataAsOrtValue(
        r->mem, w_ph, (size_t)(Tw * r->vec_dim) * sizeof(float), sh_ph, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[ni]);
    inms[ni++] = r->rvc2_in_phone;
    if (!ws) {
        ws = api->CreateTensorWithDataAsOrtValue(
            r->mem, &w_plen, sizeof(w_plen), sh_1, 1, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &ins[ni]);
        inms[ni++] = r->rvc2_in_plen;
    }
    if (!ws && r->rvc2_has_f0 && r->rvc2_in_pitch[0]) {
        ws = api->CreateTensorWithDataAsOrtValue(
            r->mem, w_pc, sizeof(w_pc), sh_p, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &ins[ni]);
        inms[ni++] = r->rvc2_in_pitch;
    }
    if (!ws && r->rvc2_has_f0 && r->rvc2_in_pitchf[0]) {
        ws = api->CreateTensorWithDataAsOrtValue(
            r->mem, w_pf, sizeof(w_pf), sh_p, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[ni]);
        inms[ni++] = r->rvc2_in_pitchf;
    }
    if (!ws) {
        ws = api->CreateTensorWithDataAsOrtValue(
            r->mem, &w_ds, sizeof(w_ds), sh_1, 1, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &ins[ni]);
        inms[ni++] = r->rvc2_in_ds;
    }
    if (!ws && r->rvc2_has_rnd && r->rvc2_in_rnd[0]) {
        int64_t sh_r[3] = {1, r->rvc2_rnd_ch, Tw};
        ws = api->CreateTensorWithDataAsOrtValue(
            r->mem, w_rn, (size_t)(r->rvc2_rnd_ch * Tw) * sizeof(float), sh_r, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ins[ni]);
        inms[ni++] = r->rvc2_in_rnd;
    }
    OrtValue *wout = NULL;
    const char *onms[1] = {r->rvc2_out_audio};
    if (!ws) ws = api->Run(r->rvc2_sess, NULL, inms, (const OrtValue *const *)ins, (size_t)ni, onms, 1, &wout);
    int warm_ok = 0;
    if (!ws && wout) {
        int wf16 = 0;
        size_t wn = rvc_validate_audio_tensor(api, wout, &wf16);
        double spf = (double)wn / (double)Tw;
        if (wn >= 1024u && spf >= 240.0 && spf <= 640.0) {
            r->rvc2_sr = (spf >= 440.0) ? 48000 : ((spf >= 360.0) ? 40000 : 32000);
            warm_ok = 1;
        } else {
            n3k0_logf(N3K0_LOG_WARN, "RVC morph voice2 warmup output invalid (n=%lu, spf=%.1f)",
                      (unsigned long)wn, spf);
        }
    }
    rvc_consume_st(api, ws);
    for (int i = 0; i < ni; i++) if (ins[i]) api->ReleaseValue(ins[i]);
    if (wout) api->ReleaseValue(wout);
    free(w_ph);
    free(w_rn);
    if (!warm_ok) return 0;
    r->has_rvc2 = 1;
    return 1;
}

static int rvc_calc_latency_samples(const RvcEngine *r, int chunk_ms);

/* Synchronous model load with automatic GPU -> CPU fallback on CreateSession / warmup failure */
static int rvc_load_sync_impl(RvcEngine *r, const char *voice_path, const char *vec_path, const char *fcpe_path,
                              const char *index_path, const char *voice2_path, int ep_pref, int allow_cpu_fallback,
                              int check_gen, uint32_t expected_gen) {
    if (!r->w_feats || !r->w_rnd || !r->w_slice48) {
        pthread_mutex_lock(&r->ctrl_lock);
        if (!check_gen || (__atomic_load_n(&r->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !r->ctrl_stop)) {
            __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
        }
        pthread_mutex_unlock(&r->ctrl_lock);
        return 0;
    }
    pthread_mutex_lock(&r->state_lock);
    rvc_release_sessions(r);
    __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);

    if (!voice_path || !voice_path[0] || !vec_path || !vec_path[0] ||
        !n3k0_file_exists_utf8(voice_path) || !n3k0_file_exists_utf8(vec_path)) {
        n3k0_logf(N3K0_LOG_WARN, "RVC model file not found (voice='%s', vec='%s')",
                  voice_path ? voice_path : "", vec_path ? vec_path : "");
        pthread_mutex_lock(&r->ctrl_lock);
        if (!check_gen || (__atomic_load_n(&r->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !r->ctrl_stop)) {
            __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
        }
        pthread_mutex_unlock(&r->ctrl_lock);
        pthread_mutex_unlock(&r->state_lock);
        return 0;
    }

    if (!r->ort_held) {
        if (!n3k0_ort_acquire(&r->api, &r->env, &r->mem, &r->lib)) {
            pthread_mutex_lock(&r->ctrl_lock);
            if (!check_gen || (__atomic_load_n(&r->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !r->ctrl_stop)) {
                __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
            }
            pthread_mutex_unlock(&r->ctrl_lock);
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
            n3k0_logf(N3K0_LOG_WARN, "FCPE GPU session failed — retrying FCPE on CPU");
            st = api->CreateSessionOptions(&r->fcpe_opts);
            if (!st) {
                n3k0_ort_configure_options(api, r->lib, r->fcpe_opts, N3K0_EP_CPU, 4);
                st = n3k0_ort_create_session_utf8(api, r->env, fcpe_path, r->fcpe_opts, &r->fcpe_sess);
            }
            fcpe_ok = (!st && r->fcpe_sess && rvc_warmup_fcpe(r));
        }
        if (!fcpe_ok) {
            n3k0_logf(N3K0_LOG_WARN, "FCPE failed to load (%s), falling back to Viterbi pitch",
                      st ? api->GetErrorMessage(st) : "warmup failed");
            if (st) { api->ReleaseStatus(st); st = NULL; }
            if (r->fcpe_sess) { api->ReleaseSession(r->fcpe_sess); r->fcpe_sess = NULL; }
            if (r->fcpe_opts) { api->ReleaseSessionOptions(r->fcpe_opts); r->fcpe_opts = NULL; }
        }
    }

    if (!r->fcpe_sess) {
        rvc_try_load_swiftf0(r);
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

    /* Optional secondary voice generator for real-time dual-voice Persona morphing (with GPU -> CPU fallback) */
    if (voice2_path && voice2_path[0] && n3k0_file_exists_utf8(voice2_path)) {
        int ep2 = N3K0_EP_ACTIVE_CPU;
        OrtStatus *s2 = api->CreateSessionOptions(&r->rvc2_opts);
        if (!s2) {
            ep2 = n3k0_ort_configure_options(api, r->lib, r->rvc2_opts, ep_pref, 6);
            s2 = n3k0_ort_create_session_utf8(api, r->env, voice2_path, r->rvc2_opts, &r->rvc2_sess);
        }
        int v2_ok = (!s2 && r->rvc2_sess && rvc_inspect_voice2(r));
        if (!v2_ok && ep2 != N3K0_EP_ACTIVE_CPU && ep_pref != N3K0_EP_CPU) {
            rvc_consume_st(api, s2);
            s2 = NULL;
            if (r->rvc2_sess) { api->ReleaseSession(r->rvc2_sess); r->rvc2_sess = NULL; }
            if (r->rvc2_opts) { api->ReleaseSessionOptions(r->rvc2_opts); r->rvc2_opts = NULL; }
            n3k0_logf(N3K0_LOG_WARN, "RVC morph voice2 GPU warmup failed — retrying on CPU");
            s2 = api->CreateSessionOptions(&r->rvc2_opts);
            if (!s2) {
                n3k0_ort_configure_options(api, r->lib, r->rvc2_opts, N3K0_EP_CPU, 6);
                s2 = n3k0_ort_create_session_utf8(api, r->env, voice2_path, r->rvc2_opts, &r->rvc2_sess);
            }
            v2_ok = (!s2 && r->rvc2_sess && rvc_inspect_voice2(r));
        }
        if (v2_ok) {
            n3k0_logf(N3K0_LOG_INFO, "RVC secondary morph voice ready (%s, sr=%d Hz)", voice2_path, r->rvc2_sr);
        } else {
            n3k0_logf(N3K0_LOG_WARN, "RVC secondary morph voice failed to load (%s)",
                      s2 ? api->GetErrorMessage(s2) : "incompatible or warmup failed");
            rvc_consume_st(api, s2);
            if (r->rvc2_sess) { api->ReleaseSession(r->rvc2_sess); r->rvc2_sess = NULL; }
            if (r->rvc2_opts) { api->ReleaseSessionOptions(r->rvc2_opts); r->rvc2_opts = NULL; }
            r->has_rvc2 = 0;
        }
    }

    r->rvc_ep_active = (ep_rvc != N3K0_EP_ACTIVE_CPU) ? ep_rvc : ep_vec;
    r->warned_run = 0;
    /* Canonical lock order: state_lock -> ctrl_lock prevents TOCTOU race with unload/new load/free */
    pthread_mutex_lock(&r->ctrl_lock);
    if (check_gen && (__atomic_load_n(&r->ctrl_gen, __ATOMIC_ACQUIRE) != expected_gen || r->ctrl_stop)) {
        /* Superseded by a newer load, unload, or shutdown while loading — discard cleanly */
        pthread_mutex_unlock(&r->ctrl_lock);
        rvc_release_sessions(r);
        pthread_mutex_unlock(&r->state_lock);
        return 0;
    }
    r->morph_carrier = 0;
    __atomic_store_n(&r->ep_active_pub, r->rvc_ep_active, __ATOMIC_RELEASE);
    __atomic_store_n(&r->sr_pub, r->rvc_sr, __ATOMIC_RELEASE);
    {
        int cms = __atomic_load_n(&r->active_chunk_ms, __ATOMIC_RELAXED);
        if (cms <= 0) cms = 160;
        __atomic_store_n(&r->latency_samples, rvc_calc_latency_samples(r, cms), __ATOMIC_RELEASE);
    }
    __atomic_add_fetch(&r->load_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&r->ready, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&r->ctrl_lock);
    n3k0_logf(N3K0_LOG_INFO, "RVC Persona ready (sr=%d Hz, dim=%d, f0=%s, ep=%s, idx=%d)",
              r->rvc_sr, r->vec_dim, r->has_fcpe ? "fcpe" : (r->has_swiftf0 ? "swiftf0" : "viterbi"),
              n3k0_ort_ep_name(r->rvc_ep_active), r->idx_rows);
    pthread_mutex_unlock(&r->state_lock);
    return 1;

fail:
    if (st && api) {
        n3k0_logf(N3K0_LOG_WARN, "RVC Persona load failed: %s", api->GetErrorMessage(st));
        api->ReleaseStatus(st);
    }
    int used_gpu = (ep_vec != N3K0_EP_ACTIVE_CPU || ep_rvc != N3K0_EP_ACTIVE_CPU);
    rvc_release_sessions(r);
    pthread_mutex_unlock(&r->state_lock);
    if (check_gen) {
        pthread_mutex_lock(&r->ctrl_lock);
        int stale = (__atomic_load_n(&r->ctrl_gen, __ATOMIC_ACQUIRE) != expected_gen || r->ctrl_stop);
        pthread_mutex_unlock(&r->ctrl_lock);
        if (stale) return 0;
    }
    if (allow_cpu_fallback && used_gpu && ep_pref != N3K0_EP_CPU) {
        n3k0_logf(N3K0_LOG_WARN, "RVC GPU session failed — retrying on CPU");
        return rvc_load_sync_impl(r, voice_path, vec_path, fcpe_path, index_path, voice2_path, N3K0_EP_CPU, 0,
                                  check_gen, expected_gen);
    }
    pthread_mutex_lock(&r->ctrl_lock);
    if (!check_gen || (__atomic_load_n(&r->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !r->ctrl_stop)) {
        __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
    }
    pthread_mutex_unlock(&r->ctrl_lock);
    return 0;
}

static void rvc_ensure_buffers(RvcEngine *r);

static int rvc_load_sync2(RvcEngine *r, const char *voice_path, const char *vec_path, const char *fcpe_path,
                          const char *index_path, const char *voice2_path, int ep_pref) {
    pthread_mutex_lock(&r->ctrl_lock);
    rvc_ensure_buffers(r);
    pthread_mutex_unlock(&r->ctrl_lock);
    return rvc_load_sync_impl(r, voice_path, vec_path, fcpe_path, index_path, voice2_path, ep_pref, 1, 0, 0u);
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

/* 4x unrolled cosine top-8 feature index retrieval on active frames [start_f, end_f) */
static void rvc_apply_index(const RvcEngine *r, float *feats, const float *f0, int end_f, int start_f,
                            double index_rate, double protect) {
    if (!r->idx_raw || !r->idx_norm || r->idx_rows <= 0 || r->idx_dim != r->vec_dim || index_rate <= 0.01) return;
    const int D = r->vec_dim;
    const int K = 8;
    const int rows = r->idx_rows;
    int stride = (rows > 16384) ? (rows / 16384 + 1) : 1;
    if (start_f < 0) start_f = 0;

    float qnorm[RVC_MAX_DIM];
    float retr[RVC_MAX_DIM];
    float prev_raw[RVC_MAX_DIM];
    int have_prev = 0;
    for (int t = start_f; t < end_f; t++) {
        float *ft = feats + (size_t)t * (size_t)D;
        double rate = index_rate;
        if (f0[t] <= 0.0f) {
            rate *= (1.0 - 2.0 * protect);
            if (rate <= 0.01) continue;
        }
        /* ContentVec 20 ms embeddings are duplicated across adjacent 10 ms frames: reuse exact retrieval */
        if (!have_prev || memcmp(ft, prev_raw, (size_t)D * sizeof(float)) != 0) {
            memcpy(prev_raw, ft, (size_t)D * sizeof(float));
            have_prev = 0;
            double qs = 0.0;
            for (int d = 0; d < D; d++) qs += (double)ft[d] * (double)ft[d];
            float qinv = (float)(1.0 / sqrt(qs + 1e-12));
            for (int d = 0; d < D; d++) qnorm[d] = ft[d] * qinv;

            float best_s[8];
            int best_i[8];
            for (int k = 0; k < K; k++) { best_s[k] = -1e9f; best_i[k] = -1; }
            const int d4 = D & ~3;
            if (r->idx_ivf_nlist > 0 && r->idx_centroids && r->idx_ivf_offsets && r->idx_ivf_counts) {
                /* Fast IVF coarse Voronoi probing: score centroids then scan only top nprobe clusters */
                int nprobe = r->idx_ivf_nprobe;
                if (nprobe > 32) nprobe = 32;
                float probe_s[32];
                int probe_l[32];
                for (int p = 0; p < nprobe; p++) { probe_s[p] = -1e30f; probe_l[p] = -1; }
                for (int l = 0; l < r->idx_ivf_nlist; l++) {
                    if (r->idx_ivf_counts[l] <= 0) continue;
                    const float *ct = r->idx_centroids + (size_t)l * (size_t)D;
                    float score;
                    if (r->idx_ivf_metric == 0) {
                        float a0 = 0.0f, a1 = 0.0f, a2 = 0.0f, a3 = 0.0f;
                        for (int d = 0; d < d4; d += 4) {
                            a0 += ft[d] * ct[d]; a1 += ft[d + 1] * ct[d + 1];
                            a2 += ft[d + 2] * ct[d + 2]; a3 += ft[d + 3] * ct[d + 3];
                        }
                        score = (a0 + a1) + (a2 + a3);
                        for (int d = d4; d < D; d++) score += ft[d] * ct[d];
                    } else {
                        float a0 = 0.0f, a1 = 0.0f, a2 = 0.0f, a3 = 0.0f;
                        for (int d = 0; d < d4; d += 4) {
                            float x0 = ft[d] - ct[d], x1 = ft[d + 1] - ct[d + 1];
                            float x2 = ft[d + 2] - ct[d + 2], x3 = ft[d + 3] - ct[d + 3];
                            a0 += x0 * x0; a1 += x1 * x1; a2 += x2 * x2; a3 += x3 * x3;
                        }
                        float dist2 = (a0 + a1) + (a2 + a3);
                        for (int d = d4; d < D; d++) { float x = ft[d] - ct[d]; dist2 += x * x; }
                        score = -dist2;
                    }
                    if (score > probe_s[nprobe - 1]) {
                        int pos = nprobe - 1;
                        while (pos > 0 && score > probe_s[pos - 1]) {
                            probe_s[pos] = probe_s[pos - 1];
                            probe_l[pos] = probe_l[pos - 1];
                            pos--;
                        }
                        probe_s[pos] = score;
                        probe_l[pos] = l;
                    }
                }
                for (int p = 0; p < nprobe; p++) {
                    int l = probe_l[p];
                    if (l < 0) continue;
                    int lo = r->idx_ivf_offsets[l];
                    int hi = lo + r->idx_ivf_counts[l];
                    if (hi > rows) hi = rows;
                    for (int i = lo; i < hi; i++) {
                        const float *rn = r->idx_norm + (size_t)i * (size_t)D;
                        float s0 = 0.0f, s1 = 0.0f, s2 = 0.0f, s3 = 0.0f;
                        for (int d = 0; d < d4; d += 4) {
                            s0 += qnorm[d] * rn[d]; s1 += qnorm[d + 1] * rn[d + 1];
                            s2 += qnorm[d + 2] * rn[d + 2]; s3 += qnorm[d + 3] * rn[d + 3];
                        }
                        float dot = (s0 + s1) + (s2 + s3);
                        for (int d = d4; d < D; d++) dot += qnorm[d] * rn[d];
                        if (dot > best_s[K - 1]) {
                            int pos = K - 1;
                            while (pos > 0 && dot > best_s[pos - 1]) {
                                best_s[pos] = best_s[pos - 1];
                                best_i[pos] = best_i[pos - 1];
                                pos--;
                            }
                            best_s[pos] = dot;
                            best_i[pos] = i;
                        }
                    }
                }
            } else {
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
            have_prev = 1;
        }
        float a = (float)rate, b = 1.0f - a;
        for (int d = 0; d < D; d++) ft[d] = b * ft[d] + a * retr[d];
    }
}

/* Phase-coherent spectral-envelope dual-voice morphing (1024-pt STFT, hop=256, sqrt-Hann COLA).
 * Transfers smooth cepstral vocal-tract log-envelope of target voice onto dominant carrier's coherent
 * harmonic phase — completely eliminates NSF-HiFiGAN waveform-sum chorusing / comb-filtering! */
static void rvc_morph_spectral_blend_one(RvcEngine *r, const float *car, const float *tgt,
                                         float *dst, int len, double alpha) {
    const int N = 1024, HOP = 256, NB = N / 2 + 1, LIFTER = 44;
    double win[1024], xa[1024], xb[1024];
    double ra[513], ia[513], rb[513], ib[513];
    double lma[513], lmb[513], cbuf[1024], cre[513], cim[513], tre[512], tim[512];
    double lw[1024];
    for (int n = 0; n < N; n++) {
        win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * (double)n / (double)N));
        int q = (n <= N / 2) ? n : (N - n);
        if (q < (int)(0.75 * LIFTER)) lw[n] = 1.0;
        else if (q < LIFTER) lw[n] = 0.5 + 0.5 * cos(M_PI * (q - 0.75 * LIFTER) / (0.25 * LIFTER));
        else lw[n] = 0.0;
    }

    float *out = (float *)calloc((size_t)len, sizeof(float));
    float *wsum = (float *)calloc((size_t)len, sizeof(float));
    if (!out || !wsum) {
        free(out);
        free(wsum);
        memcpy(dst, car, (size_t)len * sizeof(float));
        return;
    }

    for (int pos = 0; pos < len; pos += HOP) {
        for (int n = 0; n < N; n++) {
            int idx = pos + n - N / 2;
            float vc = (idx >= 0 && idx < len) ? car[idx] : 0.0f;
            float vt = (idx >= 0 && idx < len) ? tgt[idx] : 0.0f;
            xa[n] = (double)vc * win[n];
            xb[n] = (double)vt * win[n];
        }
        n3k0_rfft_fwd(r->morph_rfft, xa, ra, ia);
        n3k0_rfft_fwd(r->morph_rfft, xb, rb, ib);
        for (int k = 0; k < NB; k++) {
            lma[k] = 0.5 * log(ra[k] * ra[k] + ia[k] * ia[k] + 1e-12);
            lmb[k] = 0.5 * log(rb[k] * rb[k] + ib[k] * ib[k] + 1e-12);
        }
        /* Compute smooth spectral-envelope difference via cepstral liftering on (lmb - lma) directly! */
        double diff_lm[513];
        for (int k = 0; k < NB; k++) diff_lm[k] = lmb[k] - lma[k];
        n3k0_rfft_even_inv(r->morph_rfft, diff_lm, cbuf, tre, tim);
        for (int n = 0; n < N; n++) cbuf[n] *= lw[n];
        n3k0_rfft_fwd(r->morph_rfft, cbuf, cre, cim);
        for (int k = 0; k < NB; k++) {
            /* Smooth vocal-tract timbre transfer (clamped +/-12 dB) on carrier's exact coherent phase */
            double g = exp(clampd(alpha * cre[k], -1.38, 1.38));
            ra[k] *= g;
            ia[k] *= g;
        }
        n3k0_rfft_inv(r->morph_rfft, ra, ia, xa, tre, tim);
        for (int n = 0; n < N; n++) {
            int idx = pos + n - N / 2;
            if (idx >= 0 && idx < len) {
                out[idx] += (float)(xa[n] * win[n]);
                wsum[idx] += (float)(win[n] * win[n]);
            }
        }
    }
    for (int i = 0; i < len; i++) {
        float v = (wsum[i] > 1e-6f) ? (out[i] / wsum[i]) : car[i];
        dst[i] = isfinite(v) ? v : car[i];
    }
    free(out);
    free(wsum);
}

static void rvc_morph_spectral_blend(RvcEngine *r, float *a, const float *b, int len, float m) {
    if (!r || !a || !b || len < 1024) return;
    if (!r->morph_rfft) {
        r->morph_rfft = (N3k0RFFT *)malloc(sizeof(N3k0RFFT));
        if (!r->morph_rfft) return;
        n3k0_rfft_init(r->morph_rfft, 1024);
    }
    /* Hysteresis-latched single phase carrier avoids dual-waveform chorusing/comb cancellation
     * near morph=0.50 (while keeping smooth log-spectral envelope interpolation and halving CPU). */
    if (m >= 0.52f) r->morph_carrier = 1;
    else if (m <= 0.48f) r->morph_carrier = 0;
    if (r->morph_carrier) {
        rvc_morph_spectral_blend_one(r, b, a, a, len, (double)(1.0f - m));
    } else {
        rvc_morph_spectral_blend_one(r, a, b, a, len, (double)m);
    }
}

/* Execute one full ContentVec + FCPE/SwiftF0 + RVC v2 + Polyphase Slice Resample + SOLA step */
static void rvc_infer_chunk(RvcEngine *r, const float *in16, const float *viterbi_f0, int n16,
                            int chunk_ms, const RvcCtl *ctl, float *out_chunk48) {
    const int chunk48 = (chunk_ms * RVC_SR_OUT) / 1000;
    const int right16 = (RVC_CTX_RIGHT_MS * RVC_SR_IN) / 1000;
    const int chunk16 = (chunk_ms * RVC_SR_IN) / 1000;

    if (!r->w_feats || !r->w_rnd || !r->w_slice48 || !r->w_pad16) {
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
    double sil_thr = (ctl->silence_thr > 0.0004) ? ctl->silence_thr : 0.0008;
    if (act_rms < sil_thr || !__atomic_load_n(&r->ready, __ATOMIC_ACQUIRE)) {
        memset(out_chunk48, 0, (size_t)chunk48 * sizeof(float));
        if (r->have_sola) {
            for (int i = 0; i < RVC_SOLA_LEN && i < chunk48; i++) {
                float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(RVC_SOLA_LEN - 1));
                out_chunk48[i] = r->sola_tail[i] * (1.0f - a);
            }
            memset(r->sola_tail, 0, sizeof(r->sola_tail));
            r->have_sola = 0;
        }
        r->sola_drift = 0;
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
    float *yraw_conv = NULL;
    int ni = 0;

    /* 2. ContentVec forward pass with zero-latency 40 ms tapered right mirror-pad
     * (gives sola_tail 68 ms of clean receptive-field context instead of 28 ms at +0.0 ms latency!) */
    const int pad_n16 = (n16 + RVC_PAD_RIGHT16 <= RVC_MAX_PAD_IN16) ? (n16 + RVC_PAD_RIGHT16) : n16;
    const int actual_pad16 = pad_n16 - n16;
    memcpy(r->w_pad16, in16, (size_t)n16 * sizeof(float));
    for (int i = 0; i < actual_pad16; i++) {
        int src_i = n16 - 1 - i;
        if (src_i < 0) src_i = 0;
        float taper = 0.5f + 0.5f * cosf((float)M_PI * (float)i / (float)actual_pad16);
        r->w_pad16[n16 + i] = in16[src_i] * taper;
    }
    const float *feed16 = r->w_pad16;

    int64_t vec_sh2[2] = {1, pad_n16};
    int64_t vec_sh3[3] = {1, 1, pad_n16};
    st = api->CreateTensorWithDataAsOrtValue(
        r->mem, (void *)feed16, (size_t)pad_n16 * sizeof(float),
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
    if (!st && (vet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT || vet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16))
        st = api->GetTensorMutableData(vec_out, (void **)&vdata);
    if (st || !vdata ||
        (vet != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT && vet != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16) ||
        vnd != 3 || vdims[0] != 1 || vdims[1] <= 0 || vdims[1] > 65536 || vdims[2] != r->vec_dim)
        goto run_fail;

    /* RVC v2 TextEncoder is trained on PyTorch F.interpolate(scale_factor=2, mode='nearest'):
     * matching nearest-neighbor 50->100 Hz upsampling keeps features strictly on-manifold! */
    int T_vec = (int)vdims[1];
    int T = T_vec * 2;
    if (T > RVC_MAX_FRAMES) T = RVC_MAX_FRAMES;
    const int D = r->vec_dim;
    if (vet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16) {
        const uint16_t *v16 = (const uint16_t *)vdata;
        for (int t = 0; t < T; t++) {
            int sv = t / 2;
            if (sv >= T_vec) sv = T_vec - 1;
            float *dst = r->w_feats + (size_t)t * (size_t)D;
            const uint16_t *src = v16 + (size_t)sv * (size_t)D;
            for (int d = 0; d < D; d++) dst[d] = rvc_f16_to_f32(src[d]);
        }
    } else {
        for (int t = 0; t < T; t++) {
            int sv = t / 2;
            if (sv >= T_vec) sv = T_vec - 1;
            memcpy(r->w_feats + (size_t)t * (size_t)D, vdata + (size_t)sv * (size_t)D, (size_t)D * sizeof(float));
        }
    }

    /* 3. Pitch extraction (FCPE -> bundled SwiftF0 2.4ms -> lag-compensated Viterbi fallback) */
    float f0_hz[RVC_MAX_FRAMES];
    memset(f0_hz, 0, sizeof(f0_hz));
    int got_neural_f0 = 0;
    if (r->has_fcpe && r->fcpe_sess) {
        int64_t fsh2[2] = {1, pad_n16};
        int64_t fsh3[3] = {1, pad_n16, 1};
        st = api->CreateTensorWithDataAsOrtValue(r->mem, (void *)feed16, (size_t)pad_n16 * sizeof(float),
                                                 r->fcpe_in_rank == 3 ? fsh3 : fsh2,
                                                 (size_t)(r->fcpe_in_rank == 3 ? 3 : 2),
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
                                 fdims[0] == 1 && fdims[1] > 0 && fdims[1] <= 65536 && fdims[2] == RVC_FCPE_BINS)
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
                    got_neural_f0 = 1;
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
        if (!got_neural_f0 && ++r->fcpe_fail_cnt >= 5) {
            n3k0_logf(N3K0_LOG_WARN, "FCPE failed repeatedly — switching to SwiftF0/Viterbi fallback");
            r->has_fcpe = 0;
            if (!r->has_swiftf0) rvc_try_load_swiftf0(r);
        }
    }
    if (!got_neural_f0 && r->has_swiftf0 && r->swift_sess) {
        /* Bundled SwiftF0 (hop=256 @ 16 kHz = 16 ms -> aligned +160 samp to ContentVec center & log-interp!) */
        int64_t ash[2] = {1, pad_n16};
        float fmin_v = 50.0f, fmax_v = 1000.0f;
        OrtValue *s_ins[3] = {NULL, NULL, NULL};
        OrtValue *s_outs[2] = {NULL, NULL};
        OrtStatus *ss = api->CreateTensorWithDataAsOrtValue(r->mem, (void *)feed16, (size_t)pad_n16 * sizeof(float), ash, 2,
                                                            ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &s_ins[0]);
        if (!ss) ss = api->CreateTensorWithDataAsOrtValue(r->mem, &fmin_v, sizeof(float), NULL, 0,
                                                          ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &s_ins[1]);
        if (!ss) ss = api->CreateTensorWithDataAsOrtValue(r->mem, &fmax_v, sizeof(float), NULL, 0,
                                                          ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &s_ins[2]);
        static const char *s_in_nm[3] = {"audio", "fmin", "fmax"};
        static const char *s_out_nm[2] = {"pitch", "confidence"};
        if (!ss) ss = api->Run(r->swift_sess, NULL, s_in_nm, (const OrtValue *const *)s_ins, 3, s_out_nm, 2, s_outs);
        if (!ss && s_outs[0] && s_outs[1]) {
            OrtTensorTypeAndShapeInfo *pi = NULL, *ci = NULL;
            ONNXTensorElementDataType pet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
            ONNXTensorElementDataType cet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
            int64_t pdims[4] = {0}, cdims[4] = {0};
            size_t pnd = 0, cnd = 0;
            double *p_hz = NULL;
            float *p_conf = NULL;
            OrtStatus *p1 = api->GetTensorTypeAndShape(s_outs[0], &pi);
            OrtStatus *c1 = !p1 ? api->GetTensorTypeAndShape(s_outs[1], &ci) : NULL;
            if (!p1 && !c1 && pi && ci) {
                OrtStatus *p2 = api->GetTensorElementType(pi, &pet);
                OrtStatus *p3 = !p2 ? api->GetDimensionsCount(pi, &pnd) : NULL;
                OrtStatus *p4 = (!p2 && !p3 && pnd == 2) ? api->GetDimensions(pi, pdims, 2) : NULL;
                OrtStatus *c2 = (!p2 && !p3 && !p4) ? api->GetTensorElementType(ci, &cet) : NULL;
                OrtStatus *c3 = (!p2 && !p3 && !p4 && !c2) ? api->GetDimensionsCount(ci, &cnd) : NULL;
                OrtStatus *c4 = (!p2 && !p3 && !p4 && !c2 && !c3 && cnd == 2) ? api->GetDimensions(ci, cdims, 2) : NULL;
                int p_is_f64 = (pet == ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE);
                int p_is_f32 = (pet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT);
                void *p_raw = NULL;
                OrtStatus *p5 = (!p2 && !p3 && !p4 && !c2 && !c3 && !c4 &&
                                 (p_is_f64 || p_is_f32) &&
                                 cet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT &&
                                 pdims[0] == 1 && pdims[1] > 1 && pdims[1] <= 65536 && cdims[0] == 1 &&
                                 cdims[1] == pdims[1])
                                    ? api->GetTensorMutableData(s_outs[0], &p_raw)
                                    : NULL;
                OrtStatus *c5 = (!p5 && p_raw) ? api->GetTensorMutableData(s_outs[1], (void **)&p_conf) : NULL;
                if (!p2 && !p3 && !p4 && !c2 && !c3 && !c4 && !p5 && !c5 && p_raw && p_conf) {
                    int nf = (int)pdims[1];
                    const double *p_d = p_is_f64 ? (const double *)p_raw : NULL;
                    const float *p_f = p_is_f32 ? (const float *)p_raw : NULL;
                    for (int t = 0; t < T; t++) {
                        /* Align SwiftF0 (centered 16 ms hop) to ContentVec unpadded CNN center (+160 samp = +10 ms) */
                        double pos = ((double)t * 160.0 + 160.0) / 256.0;
                        int idx = (int)floor(pos);
                        double fr = pos - (double)idx;
                        if (idx < 0) idx = 0;
                        if (idx >= nf) idx = nf - 1;
                        int idx2 = (idx + 1 < nf) ? (idx + 1) : idx;
                        double v1 = p_d ? p_d[idx] : (double)p_f[idx];
                        double v2 = p_d ? p_d[idx2] : (double)p_f[idx2];
                        float c1v = p_conf[idx], c2v = p_conf[idx2];
                        if (c1v >= 0.22f && c2v >= 0.22f && v1 > 45.0 && v2 > 45.0) {
                            f0_hz[t] = (float)exp((1.0 - fr) * log(v1) + fr * log(v2));
                        } else if (c1v >= 0.28f && v1 > 45.0) {
                            f0_hz[t] = (float)v1;
                        } else {
                            f0_hz[t] = 0.0f;
                        }
                    }
                    got_neural_f0 = 1;
                    r->swift_fail_cnt = 0;
                }
                rvc_consume_st(api, p2); rvc_consume_st(api, p3); rvc_consume_st(api, p4);
                rvc_consume_st(api, c2); rvc_consume_st(api, c3); rvc_consume_st(api, c4);
                rvc_consume_st(api, p5); rvc_consume_st(api, c5);
            }
            if (pi) api->ReleaseTensorTypeAndShapeInfo(pi);
            if (ci) api->ReleaseTensorTypeAndShapeInfo(ci);
            rvc_consume_st(api, p1);
            rvc_consume_st(api, c1);
            (void)p_hz;
        }
        rvc_consume_st(api, ss);
        for (int i = 0; i < 3; i++) if (s_ins[i]) api->ReleaseValue(s_ins[i]);
        for (int i = 0; i < 2; i++) if (s_outs[i]) api->ReleaseValue(s_outs[i]);
        if (!got_neural_f0 && ++r->swift_fail_cnt >= 5) {
            r->has_swiftf0 = 0;
            n3k0_logf(N3K0_LOG_WARN, "SwiftF0 failed repeatedly — falling back to Viterbi F0");
        }
    }
    if (got_neural_f0 && T >= 3) {
        /* 3-frame median spike suppressor eliminates single-frame NSF-HiFiGAN sine chirps */
        float tmp_f0[RVC_MAX_FRAMES];
        memcpy(tmp_f0, f0_hz, sizeof(float) * (size_t)T);
        for (int t = 1; t < T - 1; t++) {
            float a = tmp_f0[t - 1], b = tmp_f0[t], c = tmp_f0[t + 1];
            if (a > 0.0f && b > 0.0f && c > 0.0f) {
                f0_hz[t] = fmaxf(fminf(a, b), fminf(fmaxf(a, b), c));
            }
        }
    }
    if (!got_neural_f0 && viterbi_f0) {
        int n_vit = n16 / 160;
        int lag_f = ctl->low_latency ? 4 : 5;
        for (int t = 0; t < T; t++) {
            int idx = t + lag_f;
            if (idx >= n_vit) idx = n_vit - 1;
            f0_hz[t] = (idx >= 0 && idx < RVC_MAX_FRAMES) ? viterbi_f0[idx] : 0.0f;
        }
    }

    /* 4. Optional cosine feature index retrieval on active frames (accounting for tapered right mirror-pad) */
    if (r->idx_rows > 0 && ctl->index_rate > 0.01) {
        int pad_f = actual_pad16 / 160;
        int end_f = T - pad_f;
        if (end_f < 0) end_f = 0;
        int start_f = end_f - (chunk_ms + RVC_CTX_RIGHT_MS) / 10 - 6;
        rvc_apply_index(r, r->w_feats, f0_hz, end_f, start_f, ctl->index_rate, ctl->protect);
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
    int need_rnd = (r->rvc_has_rnd && r->rvc_in_rnd[0]) ||
                   (r->has_rvc2 && r->rvc2_sess && ctl->morph > 0.01 && r->rvc2_has_rnd && r->rvc2_in_rnd[0]);
    if (!st && need_rnd) {
        int ch = r->rvc_rnd_ch;
        if (r->has_rvc2 && r->rvc2_rnd_ch > ch) ch = r->rvc2_rnd_ch;
        if (ch < 1) ch = 192;
        if (ch > 512) ch = 512;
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
    }
    if (!st && r->rvc_has_rnd && r->rvc_in_rnd[0]) {
        const size_t rn = (size_t)r->rvc_rnd_ch * (size_t)T;
        st = api->CreateTensorWithDataAsOrtValue(r->mem, r->w_rnd, rn * sizeof(float), sh_rnd, 3,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &rvc_vals[ni]);
        in_names[ni++] = r->rvc_in_rnd;
    }
    const char *rout_nm[1] = {r->rvc_out_audio};
    if (!st) st = api->Run(r->rvc_sess, NULL, in_names, (const OrtValue *const *)rvc_vals, (size_t)ni, rout_nm, 1, &rvc_out);
    if (st || !rvc_out) goto run_fail;

    int out_is_f16 = 0;
    size_t out_n = rvc_validate_audio_tensor(api, rvc_out, &out_is_f16);
    float *yraw = NULL;
    if (out_n >= 1024) st = api->GetTensorMutableData(rvc_out, (void **)&yraw);
    if (st || !yraw || out_n < 1024) goto run_fail;
    if (out_is_f16) {
        yraw_conv = (float *)malloc(out_n * sizeof(float));
        if (!yraw_conv) goto run_fail;
        const uint16_t *h = (const uint16_t *)yraw;
        for (size_t i = 0; i < out_n; i++) yraw_conv[i] = rvc_f16_to_f32(h[i]);
        yraw = yraw_conv;
    }

    /* 7. Polyphase resample ONLY the active SOLA+chunk slice (excluding right mirror pad!) */
    int n48 = (int)floor((double)out_n * (double)RVC_SR_OUT / (double)r->rvc_sr);
    const int pad48 = actual_pad16 * 3;
    const int right48 = (RVC_CTX_RIGHT_MS * RVC_SR_OUT) / 1000;
    int start0 = n48 - pad48 - right48 - chunk48;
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

    /* Optional Dual-Voice Persona Morphing: shares ContentVec + SwiftF0/FCPE pass! */
    if (r->has_rvc2 && r->rvc2_sess && r->w_slice48_b && ctl->morph > 0.01) {
        double m = ctl->morph > 1.0 ? 1.0 : ctl->morph;
        const char *in2_names[6];
        OrtValue *in2_vals[6] = {0};
        int ni2 = 0;
        OrtStatus *s2 = api->CreateTensorWithDataAsOrtValue(r->mem, r->w_feats, (size_t)(T * D) * sizeof(float),
                                                            sh_phone, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in2_vals[ni2]);
        in2_names[ni2++] = r->rvc2_in_phone;
        if (!s2) {
            s2 = api->CreateTensorWithDataAsOrtValue(r->mem, &plen, sizeof(plen), sh_1, 1,
                                                     ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &in2_vals[ni2]);
            in2_names[ni2++] = r->rvc2_in_plen;
        }
        if (!s2 && r->rvc2_has_f0 && r->rvc2_in_pitch[0]) {
            s2 = api->CreateTensorWithDataAsOrtValue(r->mem, pitch_q, (size_t)T * sizeof(int64_t), sh_p, 2,
                                                     ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &in2_vals[ni2]);
            in2_names[ni2++] = r->rvc2_in_pitch;
        }
        if (!s2 && r->rvc2_has_f0 && r->rvc2_in_pitchf[0]) {
            s2 = api->CreateTensorWithDataAsOrtValue(r->mem, pitch_f, (size_t)T * sizeof(float), sh_p, 2,
                                                     ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in2_vals[ni2]);
            in2_names[ni2++] = r->rvc2_in_pitchf;
        }
        if (!s2) {
            s2 = api->CreateTensorWithDataAsOrtValue(r->mem, &ds, sizeof(ds), sh_1, 1,
                                                     ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &in2_vals[ni2]);
            in2_names[ni2++] = r->rvc2_in_ds;
        }
        if (!s2 && r->rvc2_has_rnd && r->rvc2_in_rnd[0]) {
            int64_t sh_r2[3] = {1, r->rvc2_rnd_ch, T};
            s2 = api->CreateTensorWithDataAsOrtValue(r->mem, r->w_rnd, (size_t)(r->rvc2_rnd_ch * T) * sizeof(float),
                                                     sh_r2, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in2_vals[ni2]);
            in2_names[ni2++] = r->rvc2_in_rnd;
        }
        OrtValue *out2 = NULL;
        const char *o2_nm[1] = {r->rvc2_out_audio};
        if (!s2) s2 = api->Run(r->rvc2_sess, NULL, in2_names, (const OrtValue *const *)in2_vals, (size_t)ni2, o2_nm, 1, &out2);
        if (!s2 && out2) {
            int o2_f16 = 0;
            size_t o2_n = rvc_validate_audio_tensor(api, out2, &o2_f16);
            double spf2 = (double)o2_n / (double)T;
            int o2_ok = (o2_n >= 1024u && spf2 >= 240.0 && spf2 <= 640.0);
            float *y2 = NULL, *y2_conv = NULL;
            OrtStatus *s_d2 = o2_ok ? api->GetTensorMutableData(out2, (void **)&y2) : NULL;
            if (o2_ok && !s_d2 && y2) {
                r->rvc2_sr = (spf2 >= 440.0) ? 48000 : ((spf2 >= 360.0) ? 40000 : 32000);
                if (o2_f16) {
                    y2_conv = (float *)malloc(o2_n * sizeof(float));
                    if (y2_conv) {
                        const uint16_t *h2 = (const uint16_t *)y2;
                        for (size_t i = 0; i < o2_n; i++) y2_conv[i] = rvc_f16_to_f32(h2[i]);
                        y2 = y2_conv;
                    } else {
                        y2 = NULL;
                    }
                }
                if (y2) {
                    rvc_resample_slice_to_48k(y2, (int)o2_n, r->rvc2_sr, slice_origin, slice_len, r->w_slice48_b);
                    /* RMS-matched morph blend keeps loudness rock-steady and NaN-safe */
                    double e1 = 1e-12, e2 = 1e-12;
                    for (int i = 0; i < slice_len; i++) {
                        float a = isfinite(r->w_slice48[i]) ? r->w_slice48[i] : 0.0f;
                        float b = isfinite(r->w_slice48_b[i]) ? r->w_slice48_b[i] : 0.0f;
                        r->w_slice48[i] = a;
                        r->w_slice48_b[i] = b;
                        e1 += (double)a * (double)a;
                        e2 += (double)b * (double)b;
                    }
                    float g2 = (float)sqrt(e1 / e2);
                    if (!isfinite(g2)) g2 = 1.0f;
                    else if (g2 < 0.35f) g2 = 0.35f;
                    else if (g2 > 2.80f) g2 = 2.80f;
                    float mf = (float)m;
                    for (int i = 0; i < slice_len; i++) r->w_slice48_b[i] *= g2;
                    /* Phase-coherent spectral-envelope morphing (eliminates dual-generator chorusing!) */
                    rvc_morph_spectral_blend(r, r->w_slice48, r->w_slice48_b, slice_len, mf);
                }
                free(y2_conv);
            } else {
                n3k0_logf(N3K0_LOG_WARN, "RVC morph voice2 output invalid (%s) — disabling morph voice",
                          s_d2 ? api->GetErrorMessage(s_d2) : "unexpected shape");
                r->has_rvc2 = 0;
            }
            rvc_consume_st(api, s_d2);
        } else {
            n3k0_logf(N3K0_LOG_WARN, "RVC morph voice2 inference failed (%s) — disabling morph voice",
                      s2 ? api->GetErrorMessage(s2) : "no output");
            r->has_rvc2 = 0;
        }
        rvc_consume_st(api, s2);
        for (int i = 0; i < ni2; i++) if (in2_vals[i]) api->ReleaseValue(in2_vals[i]);
        if (out2) api->ReleaseValue(out2);
    }

    /* 8. SOLA cross-correlation phase lock inside the resampled slice (float SIMD + stride-2 Pass 0) */
    int local_start0 = start0 - slice_origin;
    int best_off = 0;
    int was_have_sola = r->have_sola;
    if (was_have_sola && local_start0 >= RVC_SOLA_HALF && local_start0 + RVC_SOLA_HALF + RVC_SOLA_LEN <= slice_len) {
        float tail_e = 0.0f;
        for (int i = 0; i < RVC_SOLA_LEN; i++) tail_e += r->sola_tail[i] * r->sola_tail[i];
        if (tail_e > 1e-10f) {
            float tail_e2 = 0.0f;
            for (int i = 0; i < RVC_SOLA_LEN; i += 2) tail_e2 += r->sola_tail[i] * r->sola_tail[i];
            float best_cc = -2.0f;
            for (int pass = 0; pass < 2; pass++) {
                int lo = pass ? (best_off - 1) : -RVC_SOLA_HALF;
                int hi = pass ? (best_off + 1) : RVC_SOLA_HALF;
                int step = pass ? 1 : 2;
                int istr = pass ? 1 : 2;
                float te_u = pass ? tail_e : tail_e2;
                if (lo < -RVC_SOLA_HALF) lo = -RVC_SOLA_HALF;
                if (hi > RVC_SOLA_HALF) hi = RVC_SOLA_HALF;
                for (int d = lo; d <= hi; d += step) {
                    const float *cand = r->w_slice48 + local_start0 + d;
                    float dot = 0.0f, ce = 0.0f;
                    for (int i = 0; i < RVC_SOLA_LEN; i += istr) {
                        float c = cand[i];
                        dot += r->sola_tail[i] * c;
                        ce += c * c;
                    }
                    float cc = dot / sqrtf(te_u * ce + 1e-12f);
                    /* Gentle spring-centering bias keeps SOLA from pinning against +/-RVC_SOLA_HALF walls */
                    float dn = (float)d / (float)RVC_SOLA_HALF;
                    float score = cc - 0.035f * dn * dn;
                    if (score > best_cc) {
                        best_cc = score;
                        best_off = d;
                    }
                }
            }
            if (best_cc < 0.20f) best_off = 0;
        }
    }

    int sidx = local_start0 + best_off;
    if (sidx < 0) sidx = 0;
    r->sola_drift = best_off;
    for (int i = 0; i < chunk48; i++) {
        float v = (sidx + i < slice_len) ? r->w_slice48[sidx + i] : 0.0f;
        out_chunk48[i] = isfinite(v) ? v : 0.0f;
    }

    /* Smooth sub-frame (10 ms) RMS envelope matching — prevents stepwise gain jumps at chunk seams */
    float tail_gf = 1.0f;
    if (ctl->rms_mix > 0.01 && chunk_rms > 1e-5) {
        const int hop48 = 480; /* 10 ms @ 48 kHz */
        const int hop16 = 160; /* 10 ms @ 16 kHz */
        const int rms_off16 = -(RVC_CVEC_OFFSET48 / 3) + (best_off / 3);
        int nsub = chunk48 / hop48;
        if (nsub < 1) nsub = 1;
        double prev_g = 1.0;
        for (int s = 0; s < nsub; s++) {
            int i0 = s * hop48;
            int i1 = (s + 1 == nsub) ? chunk48 : (i0 + hop48);
            int m0 = act_start16 + s * hop16 + rms_off16;
            if (m0 > n16 - hop16) m0 = n16 - hop16;
            if (m0 < 0) m0 = 0;
            int m1 = m0 + hop16;
            if (m1 > n16) m1 = n16;
            double in_sq = 0.0, out_sq = 0.0;
            for (int k = m0; k < m1; k++) in_sq += (double)in16[k] * (double)in16[k];
            for (int k = i0; k < i1; k++) out_sq += (double)out_chunk48[k] * (double)out_chunk48[k];
            double in_r = sqrt(in_sq / (double)(m1 > m0 ? (m1 - m0) : 1) + 1e-12);
            double out_r = sqrt(out_sq / (double)(i1 > i0 ? (i1 - i0) : 1) + 1e-12);
            double g = (in_r > 1e-5 && out_r > 1e-5) ? pow(in_r / out_r, ctl->rms_mix) : 1.0;
            if (g < 0.30) g = 0.30;
            if (g > 2.20) g = 2.20;
            if (s == 0) prev_g = g;
            double span = (double)(i1 - i0);
            for (int k = i0; k < i1; k++) {
                double a = (double)(k - i0) / span;
                out_chunk48[k] *= (float)(prev_g + a * (g - prev_g));
            }
            prev_g = g;
            tail_gf = (float)g;
        }
    }

    /* Raised-cosine SOLA crossfade with previous chunk's tail BEFORE saving the new tail */
    if (was_have_sola) {
        for (int i = 0; i < RVC_SOLA_LEN && i < chunk48; i++) {
            float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(RVC_SOLA_LEN - 1));
            out_chunk48[i] = r->sola_tail[i] * (1.0f - a) + out_chunk48[i] * a;
        }
    } else {
        /* Soft 2 ms onset fade-in after silence bypass eliminates wake-up click */
        const int f_on = (96 < chunk48) ? 96 : chunk48;
        for (int i = 0; i < f_on; i++) {
            float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(f_on > 1 ? (f_on - 1) : 1));
            out_chunk48[i] *= a;
        }
    }
    for (int i = 0; i < RVC_SOLA_LEN; i++) {
        float v = (sidx + chunk48 + i < slice_len) ? r->w_slice48[sidx + chunk48 + i] * tail_gf : 0.0f;
        r->sola_tail[i] = isfinite(v) ? v : 0.0f;
    }
    r->have_sola = 1;
    free(yraw_conv);
    goto cleanup_ok;

run_fail:
    free(yraw_conv);
    if (!r->warned_run) {
        n3k0_logf(N3K0_LOG_WARN, "RVC Persona inference failed: %s",
                  (st && api) ? api->GetErrorMessage(st) : "tensor error");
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

static inline void rvc_wake_worker(RvcEngine *r) {
    n3k0_wake_signal(&r->work_wake);
}

static void *rvc_worker_loop(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    RvcEngine *r = (RvcEngine *)arg;
    float *local_in = (float *)malloc(sizeof(float) * RVC_MAX_IN16);
    float local_f0[RVC_MAX_FRAMES];
    float *local_out = (float *)malloc(sizeof(float) * RVC_MAX_CHUNK48);
    if (!local_in || !local_out) {
        free(local_in);
        free(local_out);
        return NULL;
    }
    uint32_t last_seq = 0u;
    while (!__atomic_load_n(&r->work_stop, __ATOMIC_ACQUIRE)) {
        uint32_t jseq = __atomic_load_n(&r->job_seq, __ATOMIC_ACQUIRE);
        if (jseq != last_seq) {
            last_seq = jseq;
            int n16 = r->job_n16;
            int chunk_ms = r->job_chunk_ms;
            uint32_t my_gen = r->job_gen;
            RvcCtl ctl = r->job_ctl;
            if (n16 > RVC_MAX_IN16) n16 = RVC_MAX_IN16;
            if (n16 < 0) n16 = 0;
            int chunk48 = (chunk_ms * RVC_SR_OUT) / 1000;
            if (chunk48 > RVC_MAX_CHUNK48) chunk48 = RVC_MAX_CHUNK48;
            memcpy(local_in, r->job_in16, (size_t)n16 * sizeof(float));
            memcpy(local_f0, r->job_f0, sizeof(local_f0));
            __atomic_store_n(&r->job_consumed_seq, jseq, __ATOMIC_RELEASE);

            if (my_gen != __atomic_load_n(&r->reset_gen, __ATOMIC_ACQUIRE)) continue;

            if (my_gen != r->worker_gen) {
                memset(r->sola_tail, 0, sizeof(r->sola_tail));
                r->have_sola = 0;
                r->w_rnd_valid = 0;
                r->morph_carrier = 0;
                r->worker_gen = my_gen;
            }

            rvc_infer_chunk(r, local_in, local_f0, n16, chunk_ms, &ctl, local_out);

            if (my_gen == __atomic_load_n(&r->reset_gen, __ATOMIC_ACQUIRE) &&
                !__atomic_load_n(&r->work_stop, __ATOMIC_ACQUIRE)) {
                uint32_t dw = __atomic_load_n(&r->done_w, __ATOMIC_RELAXED);
                uint32_t dr = __atomic_load_n(&r->done_r, __ATOMIC_ACQUIRE);
                if ((uint32_t)(dw - dr) < 2u) {
                    int slot = (int)(dw & 1u);
                    memcpy(r->done_out48[slot], local_out, (size_t)chunk48 * sizeof(float));
                    r->done_n48[slot] = chunk48;
                    r->done_gen[slot] = my_gen;
                    __atomic_store_n(&r->done_w, dw + 1u, __ATOMIC_RELEASE);
                }
            }
            continue;
        }
        n3k0_wake_wait_ms(&r->work_wake, 200);
    }
    free(local_in);
    free(local_out);
    return NULL;
}

static void rvc_close_owned_fd_uri(char *uri_buf) {
#ifdef __ANDROID__
    if (uri_buf && uri_buf[0]) {
        int fd = n3k0_parse_fd_uri(uri_buf);
        if (fd >= 3) close(fd);
    }
#endif
    if (uri_buf) uri_buf[0] = '\0';
}

static void rvc_dup_or_copy_path(char *dst, size_t cap, const char *src) {
    if (!dst || cap == 0) return;
    dst[0] = '\0';
    if (!src || !src[0]) return;
#ifdef __ANDROID__
    if (n3k0_is_fd_uri(src)) {
        int fd = n3k0_parse_fd_uri(src);
        if (fd < 3) return;
        struct stat st;
        if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode)) return;
        int dup_fd = fcntl(fd, F_DUPFD_CLOEXEC, 3);
        if (dup_fd < 3 || dup_fd > 65535) {
            if (dup_fd >= 0) close(dup_fd);
            return;
        }
        snprintf(dst, cap, "fd://%d", dup_fd);
        return;
    }
#endif
    snprintf(dst, cap, "%s", src);
}

static void rvc_close_pending_req_fds_locked(RvcEngine *r) {
    rvc_close_owned_fd_uri(r->req_voice);
    rvc_close_owned_fd_uri(r->req_voice2);
    rvc_close_owned_fd_uri(r->req_vec);
    rvc_close_owned_fd_uri(r->req_fcpe);
    rvc_close_owned_fd_uri(r->req_index);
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
            rvc_close_pending_req_fds_locked(r);
            pthread_mutex_unlock(&r->ctrl_lock);
            break;
        }
        int cmd = r->ctrl_cmd;
        char v[1024] = {0}, v2[1024] = {0}, c[1024] = {0}, f[1024] = {0}, idx[1024] = {0};
        int ep = r->req_ep;
        if (cmd == 1) {
            snprintf(v, sizeof(v), "%s", r->req_voice);
            snprintf(v2, sizeof(v2), "%s", r->req_voice2);
            snprintf(c, sizeof(c), "%s", r->req_vec);
            snprintf(f, sizeof(f), "%s", r->req_fcpe);
            snprintf(idx, sizeof(idx), "%s", r->req_index);
            /* Transfer ownership of any dup'd fd:// descriptors to local buffers */
            r->req_voice[0] = '\0';
            r->req_voice2[0] = '\0';
            r->req_vec[0] = '\0';
            r->req_fcpe[0] = '\0';
            r->req_index[0] = '\0';
        }
        uint32_t gen = __atomic_load_n(&r->ctrl_gen, __ATOMIC_ACQUIRE);
        r->ctrl_cmd = 0;
        pthread_mutex_unlock(&r->ctrl_lock);

        if (cmd == 1) {
            __atomic_store_n(&r->loading, 1, __ATOMIC_RELEASE);
            rvc_load_sync_impl(r, v, c, f, idx, v2, ep, 1, 1, gen);
            rvc_close_owned_fd_uri(v);
            rvc_close_owned_fd_uri(v2);
            rvc_close_owned_fd_uri(c);
            rvc_close_owned_fd_uri(f);
            rvc_close_owned_fd_uri(idx);
            pthread_mutex_lock(&r->ctrl_lock);
            if (r->ctrl_cmd == 0) __atomic_store_n(&r->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&r->ctrl_lock);
        } else if (cmd == 2) {
            pthread_mutex_lock(&r->state_lock);
            rvc_release_sessions(r);
            __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&r->state_lock);
            pthread_mutex_lock(&r->ctrl_lock);
            if (r->ctrl_cmd == 0) __atomic_store_n(&r->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&r->ctrl_lock);
        }
    }
    return NULL;
}

static void rvc_ensure_buffers(RvcEngine *r) {
    if (!r->w_feats) r->w_feats = (float *)calloc((size_t)RVC_MAX_FRAMES * RVC_MAX_DIM, sizeof(float));
    if (!r->w_rnd) r->w_rnd = (float *)calloc((size_t)512 * RVC_MAX_FRAMES, sizeof(float));
    if (!r->w_slice48) r->w_slice48 = (float *)calloc(RVC_SLICE48_CAP, sizeof(float));
    if (!r->w_slice48_b) r->w_slice48_b = (float *)calloc(RVC_SLICE48_CAP, sizeof(float));
    if (!r->w_pad16) r->w_pad16 = (float *)calloc(RVC_MAX_PAD_IN16, sizeof(float));
}

static void rvc_ensure_workers(RvcEngine *r) {
    pthread_mutex_lock(&r->ctrl_lock);
    rvc_ensure_buffers(r);
    if (r->use_async) {
        if (!__atomic_load_n(&r->work_started, __ATOMIC_ACQUIRE)) {
            if (n3k0_wake_init(&r->work_wake) == 0) {
                __atomic_store_n(&r->work_stop, 0, __ATOMIC_RELEASE);
                if (pthread_create(&r->work_th, NULL, rvc_worker_loop, r) == 0) {
                    __atomic_store_n(&r->work_started, 1, __ATOMIC_RELEASE);
                } else {
                    n3k0_logf(N3K0_LOG_WARN, "RVC worker thread creation failed");
                }
            }
        }
        if (!__atomic_load_n(&r->ctrl_started, __ATOMIC_ACQUIRE)) {
            r->ctrl_stop = 0;
            if (pthread_create(&r->ctrl_th, NULL, rvc_ctrl_loop, r) == 0) {
                __atomic_store_n(&r->ctrl_started, 1, __ATOMIC_RELEASE);
            }
        }
    }
    pthread_mutex_unlock(&r->ctrl_lock);
}

static void rvc_init(RvcEngine *r, int use_async) {
    memset(r, 0, sizeof(*r));
    n3k0_wake_reset(&r->work_wake);
    rvc_init_resampler_tables();
    pthread_mutex_init(&r->state_lock, NULL);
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
    /* Worker threads and ~600 KB scratch buffers are allocated lazily on first RVC load
     * so Pure-DSP / Hybrid sessions spawn zero idle RVC threads! */
}

/* Non-blocking async load request (spawns RVC workers lazily on first Persona load) */
static void rvc_request_load_async2(RvcEngine *r, const char *voice, const char *vec, const char *fcpe,
                                    const char *index, const char *voice2, int ep_pref) {
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    rvc_ensure_workers(r);
    if (!__atomic_load_n(&r->ctrl_started, __ATOMIC_ACQUIRE) ||
        (r->use_async && !__atomic_load_n(&r->work_started, __ATOMIC_ACQUIRE))) {
        if (!r->use_async) {
            rvc_load_sync2(r, voice, vec, fcpe, index, voice2, ep_pref);
        } else {
            __atomic_store_n(&r->failed, 1, __ATOMIC_RELEASE);
        }
        return;
    }
    __atomic_add_fetch(&r->reset_gen, 1u, __ATOMIC_ACQ_REL);

    pthread_mutex_lock(&r->ctrl_lock);
    rvc_close_pending_req_fds_locked(r);
    rvc_dup_or_copy_path(r->req_voice, sizeof(r->req_voice), voice);
    rvc_dup_or_copy_path(r->req_voice2, sizeof(r->req_voice2), voice2);
    rvc_dup_or_copy_path(r->req_vec, sizeof(r->req_vec), vec);
    rvc_dup_or_copy_path(r->req_fcpe, sizeof(r->req_fcpe), fcpe);
    rvc_dup_or_copy_path(r->req_index, sizeof(r->req_index), index);
    r->req_ep = ep_pref;
    r->ctrl_cmd = 1;
    __atomic_add_fetch(&r->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&r->loading, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
    pthread_cond_signal(&r->ctrl_cv);
    pthread_mutex_unlock(&r->ctrl_lock);
}

/* Non-blocking async unload request (safe to call on realtime audio thread) */
static void rvc_unload_async(RvcEngine *r) {
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&r->reset_gen, 1u, __ATOMIC_ACQ_REL);

    pthread_mutex_lock(&r->ctrl_lock);
    rvc_close_pending_req_fds_locked(r);
    __atomic_add_fetch(&r->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    if (!__atomic_load_n(&r->ctrl_started, __ATOMIC_ACQUIRE)) {
        r->ctrl_cmd = 0;
        pthread_mutex_unlock(&r->ctrl_lock);
        pthread_mutex_lock(&r->state_lock);
        rvc_release_sessions(r);
        __atomic_store_n(&r->failed, 0, __ATOMIC_RELEASE);
        __atomic_store_n(&r->loading, 0, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&r->state_lock);
        return;
    }
    r->ctrl_cmd = 2;
    pthread_cond_signal(&r->ctrl_cv);
    pthread_mutex_unlock(&r->ctrl_lock);
}

static void rvc_free(RvcEngine *r) {
    pthread_mutex_lock(&r->ctrl_lock);
    int cprev = __atomic_load_n(&r->ctrl_started, __ATOMIC_ACQUIRE);
    pthread_t cth = r->ctrl_th;
    r->ctrl_stop = 1;
    __atomic_store_n(&r->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&r->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    rvc_close_pending_req_fds_locked(r);
    __atomic_store_n(&r->ctrl_started, 0, __ATOMIC_RELEASE);
    pthread_cond_signal(&r->ctrl_cv);
    pthread_mutex_unlock(&r->ctrl_lock);
    if (cprev) pthread_join(cth, NULL);

    if (__atomic_load_n(&r->work_started, __ATOMIC_ACQUIRE)) {
        __atomic_store_n(&r->work_stop, 1, __ATOMIC_RELEASE);
        rvc_wake_worker(r);
        pthread_join(r->work_th, NULL);
        __atomic_store_n(&r->work_started, 0, __ATOMIC_RELEASE);
    }
    n3k0_wake_close(&r->work_wake);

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

    free(r->w_feats);     r->w_feats = NULL;
    free(r->w_rnd);       r->w_rnd = NULL;
    free(r->w_slice48);   r->w_slice48 = NULL;
    free(r->w_slice48_b); r->w_slice48_b = NULL;
    free(r->w_pad16);     r->w_pad16 = NULL;
    free(r->morph_rfft);  r->morph_rfft = NULL;
    pthread_cond_destroy(&r->ctrl_cv);
    pthread_mutex_destroy(&r->ctrl_lock);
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
    r->prime_started = 0;
    r->prime_wait48 = 0;
    r->underrun_env = 1.0;
    r->last_rv = 0.0f;
    r->excess_chunks = 0;
    r->splice_pos = 0;
    r->splice_len = 0;
    if (r->use_async) {
        /* 100% wait-free atomic generation bump: stale done slots are discarded by done_gen mismatch */
        __atomic_add_fetch(&r->reset_gen, 1u, __ATOMIC_ACQ_REL);
    } else {
        memset(r->sola_tail, 0, sizeof(r->sola_tail));
        r->have_sola = 0;
        r->w_rnd_valid = 0;
        r->morph_carrier = 0;
    }
}

static int rvc_async_prime_wait48(const RvcEngine *r, int chunk48) {
    int ep = __atomic_load_n(&r->ep_active_pub, __ATOMIC_ACQUIRE);
    /* On GPU (T_infer ~8-15 ms), 50 ms prime margin (2400 samp) saves up to -110 ms live latency! */
    if (ep != N3K0_EP_ACTIVE_CPU && chunk48 > 2400) return 2400;
    return chunk48;
}

/* Compute exact streaming latency in 48 kHz samples (including ContentVec unpadded CNN offset) */
static int rvc_calc_latency_samples(const RvcEngine *r, int chunk_ms) {
    int qms = rvc_quantize_chunk_ms(chunk_ms);
    int chunk48 = (qms * RVC_SR_OUT) / 1000;
    int right48 = (RVC_CTX_RIGHT_MS * RVC_SR_OUT) / 1000;
    int fir_half = (RVC_FIR_LEN - 1) / 2; /* 15 samples @ 48 kHz */
    int extra = r->use_async ? rvc_async_prime_wait48(r, chunk48) : 0;
    return chunk48 + extra + right48 + fir_half + RVC_CVEC_OFFSET48;
}

/* Process one 48 kHz mono block (n == 256).
 * Writes raw unmixed RVC audio to out48[] and per-sample crossfade weight [0..1] to mix_out[].
 * Returns 1 if RVC is actively running/fading (caller should blend using mix_out[i]), 0 if idle. */
static int rvc_process(RvcEngine *r, const float *in48, float *out48, float *mix_out, int n, float cur_viterbi_f0,
                       const RvcCtl *ctl) {
    int ready = __atomic_load_n(&r->ready, __ATOMIC_ACQUIRE);
    int hotswap_pending = 0;
    if (ready) {
        uint32_t lg = __atomic_load_n(&r->load_gen, __ATOMIC_ACQUIRE);
        if (lg != r->seen_load_gen) {
            if (r->mix <= 1e-6) {
                r->seen_load_gen = lg;
                rvc_reset_stream(r);
            } else {
                hotswap_pending = 1;
            }
        }
    }
    int active = (ctl->enable && ready);
    int qms = rvc_quantize_chunk_ms(ctl->chunk_ms);
    __atomic_store_n(&r->latency_samples, rvc_calc_latency_samples(r, r->active_chunk_ms), __ATOMIC_RELEASE);

    if (!active && r->mix <= 1e-6) {
        if (r->mix != 0.0 || r->primed || r->prime_started || r->prime_wait48 > 0 ||
            r->out_count > 0 || r->hop_fill16 > 0 || r->pending_chunk_ms != 0) {
            r->mix = 0.0;
            r->pending_chunk_ms = 0;
            rvc_reset_stream(r);
        }
        return 0;
    }

    /* Harvest completed async worker chunks (100% wait-free SPSC ring on RT thread). */
    if (r->use_async && __atomic_load_n(&r->work_started, __ATOMIC_ACQUIRE)) {
        uint32_t cur_gen = __atomic_load_n(&r->reset_gen, __ATOMIC_ACQUIRE);
        uint32_t dr = __atomic_load_n(&r->done_r, __ATOMIC_RELAXED);
        uint32_t dw = __atomic_load_n(&r->done_w, __ATOMIC_ACQUIRE);
        while (dr != dw) {
            int slot = (int)(dr & 1u);
            int dn = r->done_n48[slot];
            if (r->done_gen[slot] == cur_gen) {
                for (int s = 0; s < dn; s++) {
                    if (r->out_count < RVC_OUT_CAP) {
                        r->out_ring[(r->out_rpos + r->out_count) & RVC_OUT_MASK] = r->done_out48[slot][s];
                        r->out_count++;
                    }
                }
                if (r->prime_wait48 <= 0) r->primed = 1;
            }
            dr++;
            __atomic_store_n(&r->done_r, dr, __ATOMIC_RELEASE);
        }
    }

    /* Smooth fade-out -> reset -> fade-in on live chunk_ms change (no hard click/cut) */
    if (qms != r->active_chunk_ms) {
        if (r->mix <= 1e-6) {
            r->active_chunk_ms = qms;
            r->pending_chunk_ms = 0;
            __atomic_store_n(&r->latency_samples, rvc_calc_latency_samples(r, qms), __ATOMIC_RELEASE);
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
                acc += N3K0_AA_TAPS_31[k] * r->aa_hist[idx];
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

                if (r->use_async) {
                    if (__atomic_load_n(&r->work_started, __ATOMIC_ACQUIRE)) {
                        uint32_t cur_gen = __atomic_load_n(&r->reset_gen, __ATOMIC_ACQUIRE);
                        uint32_t dr = __atomic_load_n(&r->done_r, __ATOMIC_RELAXED);
                        uint32_t dw = __atomic_load_n(&r->done_w, __ATOMIC_ACQUIRE);
                        while (dr != dw) {
                            int slot = (int)(dr & 1u);
                            int dn = r->done_n48[slot];
                            if (r->done_gen[slot] == cur_gen) {
                                for (int s = 0; s < dn; s++) {
                                    if (r->out_count < RVC_OUT_CAP) {
                                        r->out_ring[(r->out_rpos + r->out_count) & RVC_OUT_MASK] = r->done_out48[slot][s];
                                        r->out_count++;
                                    }
                                }
                                if (r->prime_wait48 <= 0) r->primed = 1;
                            }
                            dr++;
                            __atomic_store_n(&r->done_r, dr, __ATOMIC_RELEASE);
                        }
                        uint32_t jseq = __atomic_load_n(&r->job_seq, __ATOMIC_RELAXED);
                        uint32_t cseq = __atomic_load_n(&r->job_consumed_seq, __ATOMIC_ACQUIRE);
                        if (jseq == cseq && !hotswap_pending && r->pending_chunk_ms == 0) {
                            memcpy(r->job_in16, r->hist16, (size_t)win16 * sizeof(float));
                            memcpy(r->job_f0, wf0, sizeof(wf0));
                            r->job_n16 = win16;
                            r->job_chunk_ms = use_ms;
                            r->job_gen = cur_gen;
                            r->job_ctl = *ctl;
                            uint32_t nseq = jseq + 1u;
                            if (nseq == 0u) nseq = 1u;
                            if (!r->prime_started) {
                                /* Hold exact prime margin before draining out_ring (tightened to 50 ms on GPU!). */
                                r->prime_started = 1;
                                r->prime_wait48 = rvc_async_prime_wait48(r, chunk48);
                            }
                            __atomic_store_n(&r->job_seq, nseq, __ATOMIC_RELEASE);
                            rvc_wake_worker(r);
                        }
                    }
                } else if (!hotswap_pending && r->pending_chunk_ms == 0) {
                    rvc_infer_chunk(r, r->hist16, wf0, win16, use_ms, ctl, r->sync_out);
                    for (int s = 0; s < chunk48; s++) {
                        if (r->out_count < RVC_OUT_CAP) {
                            r->out_ring[(r->out_rpos + r->out_count) & RVC_OUT_MASK] = r->sync_out[s];
                            r->out_count++;
                        }
                    }
                    r->primed = 1;
                }
                memmove(r->hist16, r->hist16 + chunk16, (size_t)(win16 - chunk16) * sizeof(float));
                r->hop_fill16 = 0;
                if (r->primed) {
                    if (r->out_count > (unsigned)(chunk48 + 512)) r->excess_chunks++;
                    else r->excess_chunks = 0;
                }
            }
        }
        if (++r->aa_pos >= RVC_FIR_LEN) r->aa_pos = 0;

        if (r->out_count > (unsigned)(chunk48 * 2 + 1024) ||
            (r->excess_chunks >= 2 && r->out_count > (unsigned)(chunk48 + 512))) {
            unsigned drop = r->out_count - (unsigned)chunk48;
            /* Check RMS of upcoming 256 samples: instant inaudible snap in silence, 6 ms Hann splice in speech */
            double sq = 0.0;
            unsigned k = r->out_count < 256u ? r->out_count : 256u;
            for (unsigned j = 0; j < k; j++) {
                double s = (double)r->out_ring[(r->out_rpos + j) & RVC_OUT_MASK];
                sq += s * s;
            }
            if (k > 0u && sqrt(sq / (double)k) >= 0.0056) {
                int xlen = r->out_count < 288u ? (int)r->out_count : 288;
                for (int j = 0; j < xlen; j++)
                    r->splice_old[j] = r->out_ring[(r->out_rpos + (unsigned)j) & RVC_OUT_MASK];
                r->splice_len = xlen;
                r->splice_pos = 0;
            } else {
                r->splice_pos = r->splice_len = 0;
            }
            r->out_rpos = (r->out_rpos + drop) & RVC_OUT_MASK;
            r->out_count -= drop;
            r->excess_chunks = 0;
        }
        float rv = 0.0f;
        if (r->prime_wait48 > 0) {
            r->prime_wait48--;
            if (r->prime_wait48 == 0 && r->out_count > 0) r->primed = 1;
        } else if (r->out_count > 0) {
            if (!r->primed) r->primed = 1;
            rv = r->out_ring[r->out_rpos];
            r->out_rpos = (r->out_rpos + 1) & RVC_OUT_MASK;
            r->out_count--;
            if (r->splice_pos < r->splice_len) {
                float t = (float)(r->splice_pos + 1) / (float)(r->splice_len + 1);
                float w = 0.5f - 0.5f * cosf(3.14159265f * t);
                rv = (1.0f - w) * r->splice_old[r->splice_pos] + w * rv;
                r->splice_pos++;
            }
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

        /* Keep Pure DSP live until the first async RVC chunk is primed, and hold RVC at 1.0 during exit pre-roll */
        double tgt = (ctl->dsp_preroll_hold ||
                      (active && (r->primed || (!r->use_async && r->mix > 0.5)) &&
                       r->pending_chunk_ms == 0 && !hotswap_pending))
                         ? 1.0
                         : 0.0;
        r->mix += 0.0025 * (tgt - r->mix);
        if (r->mix < 1e-6 && tgt == 0.0) r->mix = 0.0;
        if (r->mix > 1.0 - 1e-6 && tgt == 1.0) r->mix = 1.0;

        out48[i] = rv;
        mix_out[i] = (float)r->mix;
    }
    return 1;
}

#endif /* N3K0_RVC_ENGINE_H */
