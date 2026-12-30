/* ------------------------------------------------------------------ */
/* MeanVC2 Zero-Shot Streaming Voice Conversion Engine (Pure C + ORT) */
/* Zero Python / PyTorch dependency. Runs ASLP-lab MeanVC2 ONNX       */
/* graphs (`content_*.onnx`, `speaker.onnx`, `dit_*.onnx`,            */
/* `vocoder.onnx`) completely locally with wait-free RT handoff.      */
/*                                                                     */
/* Streaming architecture (benchmarked UTMOS 3.82 / OVRL 3.41 CPU):   */
/*   - Exact 80-bin Kaldi fbank (400 Povey win, 160 hop, 512 FFT)     */
/*   - Stateful FastU2++ content encoder (120 ms or 40 ms preset)     */
/*   - One-shot WavLM+ECAPA speaker.onnx reference embedding loader   */
/*     (reads any WAV/F32/EMB, supports instant dual-voice morphing,  */
/*      and releases speaker.onnx immediately after extraction!)      */
/*   - Chunked causal MeanFlow DiT (2-3 ODE steps, kv_cap=96 frames)  */
/*   - Converged-context streaming Vocos (L=24, R=6 frames) + exact   */
/*     mixed-radix 640-pt (5x128) iRFFT + spring-centered SOLA        */
/*   - 16 -> 48 kHz 16-tap Blackman-sinc polyphase upsampler          */
/* ------------------------------------------------------------------ */
#ifndef N3K0_MEANVC2_ENGINE_H
#define N3K0_MEANVC2_ENGINE_H

#include <ctype.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifdef _WIN32
#include <windows.h>
#else
#include <pthread.h>
#include <sys/resource.h>
#include <unistd.h>
#endif

extern FILE *n3k0_fopen_utf8(const char *path, const char *mode);

#include "n3k0_params.h"
#include "dsp_math.h"
#include "ort_shared.h"
#include "n3k0_log.h"
#include "n3k0_wake.h"

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

#define MVC_SR_IN 16000
#define MVC_SR_OUT 48000
#define MVC_FB_LEN 400
#define MVC_FB_HOP 160
#define MVC_FB_FFT 512
#define MVC_FB_MELS 80
#define MVC_BN_DIM 256
#define MVC_SPK_DIM 256
#define MVC_KV_CAP 96      /* bounded O(1) sliding KV window (0.96 s) for fast infinite live streaming */
#define MVC_VOC_NFFT 640   /* 5 * 128 exact mixed-radix iRFFT */
#define MVC_VOC_HOP 160
#define MVC_VOC_NB 321
#define MVC_SOLA_LEN 160   /* 10 ms @ 16 kHz */
#define MVC_SOLA_HALF 96   /* +/- 6 ms @ 16 kHz */
#define MVC_MAX_STEP16 3280 /* max content window @ 16 kHz (120 ms preset: 19 fbank frames) */
#define MVC_MAX_OUT48 16384 /* max 48 kHz samples emitted per content step */
#define MVC_OUT_CAP 65536
#define MVC_OUT_MASK (MVC_OUT_CAP - 1)
#define MVC_COND_CAP 64
#define MVC_MEL_HIST_CAP 64
#define MVC_MEL_PEND_CAP 48

typedef struct {
    int enable;
    int preset;       /* 0 = 120ms quality, 1 = 40ms low-latency */
    int steps;        /* 2..4 mean-flow ODE steps (default 2) */
    double morph;     /* 0..1 dual-reference speaker embedding blend */
    double silence_thr;
    int dsp_preroll_hold;
} MeanVcCtl;

typedef struct {
    /* Shared ORT handles */
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtMemoryInfo *mem;
    int ort_held;

    /* ONNX sessions (speaker.onnx is loaded once during emb extraction and immediately freed!) */
    OrtSessionOptions *opts_content;
    OrtSession *sess_content;
    OrtSessionOptions *opts_dit;
    OrtSession *sess_dit;
    OrtSessionOptions *opts_voc;
    OrtSession *sess_voc;

    /* Preset geometry */
    int loaded_preset; /* 0 = 120ms, 1 = 40ms */
    int c_window;      /* 19 (120ms) or 11 (40ms) fbank frames */
    int c_stride;      /* 16 (120ms) or 8 (40ms) fbank frames */
    int c_off_init;    /* 8 or 4 */
    int c_off_step;    /* 4 or 2 */
    int c_req_cache;   /* 8 or 4 */
    int c_bn_len;      /* 4 or 2 */
    int d_chunk;       /* 12 or 4 */
    int d_block;       /* 4 */
    int v_left;        /* 24 or 20 */
    int v_right;       /* 6 or 4 */

    /* Reference speaker embeddings */
    float spk_emb1[MVC_SPK_DIM];
    float spk_emb2[MVC_SPK_DIM];
    int has_emb1;
    int has_emb2;

    /* DSP helpers (Kaldi fbank + 640-pt mixed-radix iRFFT + 16->48k polyphase upsampler) */
    N3k0RFFT fb_rfft;   /* 512-pt */
    N3k0RFFT voc_rfft;  /* 256-pt -> n3k0_cfft_half computes exact 128-pt complex FFT! */
    double fb_win[MVC_FB_LEN];
    double fb_bank[MVC_FB_MELS][MVC_FB_FFT / 2 + 1];
    int fb_k0[MVC_FB_MELS];
    int fb_k1[MVC_FB_MELS];
    double voc_win[MVC_VOC_NFFT];
    double tw5_re[MVC_VOC_NFFT][5];
    double tw5_im[MVC_VOC_NFFT][5];
    float up3_sinc[3][16];

    /* Persistent worker-thread streaming caches + preallocated Vocos iSTFT scratch */
    float *att_cache;  /* [6 * 4 * req_cache * 128] */
    float *cnn_cache;  /* [6 * 1 * 256 * 8] */
    float *k_cache;    /* [4 * 1 * 2 * MVC_KV_CAP * 64] */
    float *v_cache;    /* [4 * 1 * 2 * MVC_KV_CAP * 64] */
    double *w_istft_y;
    double *w_istft_env;
    float *w_wav16;
    int w_istft_cap;
    int kv_len;
    int64_t content_offset;
    int64_t dit_offset;
    float prev_bn[MVC_BN_DIM];
    int have_prev_bn;
    float cond_fifo[MVC_COND_CAP][MVC_BN_DIM];
    int cond_len;
    float mel_hist[MVC_MEL_HIST_CAP][MVC_FB_MELS];
    int mel_hist_len;
    float mel_pend[MVC_MEL_PEND_CAP][MVC_FB_MELS]; /* converged mel frames waiting for v_right lookahead */
    int mel_pend_len;
    float next_noise[4][MVC_FB_MELS]; /* shared lookahead Gaussian noise matching MeanVC2 FRC training! */
    int have_next_noise;
    float sola_tail[MVC_SOLA_LEN];
    int have_sola;
    float up_hist[32]; /* doubled 32-float ring for 16 -> 48 kHz polyphase upsampler (zero memmove) */
    int up_pos;
    int sil_steps;
    uint32_t rng;
    int warned_run;

    /* Atomic telemetry & thread coordination */
    pthread_mutex_t state_lock;
    int ready;             /* atomic */
    int failed;            /* atomic */
    int loading;           /* atomic */
    int ep_active_pub;     /* atomic */
    int all_gpu_pub;       /* atomic: 1 only when content+dit+voc all run on non-CPU EP */
    int loaded_preset_pub; /* atomic: single source of truth for RT preset/window/stride adoption */
    int last_ms_x10;       /* atomic */
    uint32_t load_gen; /* atomic */
    uint32_t seen_load_gen;
    int use_async;

    /* Async loader thread */
    pthread_t ctrl_th;
    pthread_mutex_t ctrl_lock;
    pthread_cond_t ctrl_cv;
    int ctrl_started;
    int ctrl_stop;
    int ctrl_cmd;      /* 0=none, 1=load, 2=unload */
    uint32_t ctrl_gen; /* atomic */
    char req_dir[1024];
    char req_ref1[1024];
    char req_ref2[1024];
    int req_preset;
    int req_ep;

    /* Wait-free SPSC worker thread */
    pthread_t work_th;
    int work_started; /* atomic */
    int work_stop;    /* atomic */
    N3k0Wake work_wake;
    uint32_t job_seq;          /* atomic */
    uint32_t job_consumed_seq; /* atomic */
    uint32_t reset_gen;        /* atomic */
    uint32_t worker_gen;

    float job_in16[MVC_MAX_STEP16];
    int job_n16;
    uint32_t job_gen;
    MeanVcCtl job_ctl;

    float done_out48[2][MVC_MAX_OUT48];
    int done_n48[2];
    uint32_t done_gen[2];
    uint32_t done_r; /* atomic */
    uint32_t done_w; /* atomic */

    /* Audio-thread 48 -> 16 kHz decimation & output ring */
    int rt_preset;     /* RT-owned mirror of loaded_preset (adopted atomically via load_gen when mix <= 1e-6) */
    int rt_c_window;   /* RT-owned mirror of c_window (19 or 11) */
    int rt_c_stride;   /* RT-owned mirror of c_stride (16 or 8) */
    float aa_hist[N3K0_AA_FIR_LEN];
    int aa_pos;
    int dec_phase;
    float in16_ring[MVC_MAX_STEP16];
    int in16_fill;
    int in16_primed;
    float out_ring[MVC_OUT_CAP];
    unsigned out_rpos;
    unsigned out_count;
    int jobs_submitted;
    int primed;
    int prime_started;
    int prime_wait48; /* 120ms cadence cushion (5760 samp = 120 ms) so 16->12/12/24 cadence never underruns */
    double mix;
    double underrun_env;
    float last_mv;
    int latency_samples;
    float sync_out48[MVC_MAX_OUT48];
} MeanVc2Engine;

static double mvc_now_ms(void) {
#ifdef _WIN32
    static int64_t fq = 0;
    int64_t f = __atomic_load_n(&fq, __ATOMIC_RELAXED);
    if (f == 0) {
        LARGE_INTEGER li;
        if (QueryPerformanceFrequency(&li) && li.QuadPart > 0) {
            f = (int64_t)li.QuadPart;
            __atomic_store_n(&fq, f, __ATOMIC_RELAXED);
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

static float mvc_randn(uint32_t *st) {
    uint32_t s = *st ? *st : 0xA341316Cu;
    s ^= s << 13; s ^= s >> 17; s ^= s << 5;
    double u1 = ((double)(s >> 8) + 1.0) / 16777217.0;
    s ^= s << 13; s ^= s >> 17; s ^= s << 5;
    double u2 = ((double)(s >> 8)) / 16777216.0;
    *st = s;
    return (float)(sqrt(-2.0 * log(u1)) * cos(2.0 * M_PI * u2));
}

static void mvc_consume_st(const OrtApi *api, OrtStatus *st) {
    if (st && api) api->ReleaseStatus(st);
}

static void mvc_init_dsp_tables(MeanVc2Engine *m) {
    n3k0_rfft_init(&m->fb_rfft, MVC_FB_FFT);
    n3k0_rfft_init(&m->voc_rfft, 256); /* half == 128 for 5x128 mixed-radix 640-pt iRFFT */

    /* Povey window (pow(hann, 0.85)) */
    for (int n = 0; n < MVC_FB_LEN; n++) {
        double h = 0.5 - 0.5 * cos(2.0 * M_PI * (double)n / (double)(MVC_FB_LEN - 1));
        m->fb_win[n] = pow(h > 0.0 ? h : 0.0, 0.85);
    }

    /* Exact Kaldi 80-bin mel filterbank (20..8000 Hz, 512-pt FFT, Nyquist bin = 0) */
    const double mel_lo = 1127.0 * log(1.0 + 20.0 / 700.0);
    const double mel_hi = 1127.0 * log(1.0 + 8000.0 / 700.0);
    double centers[MVC_FB_MELS + 2];
    for (int b = 0; b < MVC_FB_MELS + 2; b++) {
        centers[b] = mel_lo + (mel_hi - mel_lo) * (double)b / (double)(MVC_FB_MELS + 1);
    }
    memset(m->fb_bank, 0, sizeof(m->fb_bank));
    for (int b = 0; b < MVC_FB_MELS; b++) { m->fb_k0[b] = MVC_FB_FFT / 2; m->fb_k1[b] = 0; }
    for (int k = 0; k < MVC_FB_FFT / 2; k++) {
        double hz = (double)k * (double)MVC_SR_IN / (double)MVC_FB_FFT;
        double fm = 1127.0 * log(1.0 + hz / 700.0);
        for (int b = 0; b < MVC_FB_MELS; b++) {
            double l = centers[b], c = centers[b + 1], r = centers[b + 2];
            double w = 0.0;
            if (fm > l && fm < r) {
                double wl = (fm - l) / (c - l);
                double wr = (r - fm) / (r - c);
                w = wl < wr ? wl : wr;
                if (w < 0.0) w = 0.0;
            }
            m->fb_bank[b][k] = w;
            if (w > 0.0) {
                if (k < m->fb_k0[b]) m->fb_k0[b] = k;
                if (k + 1 > m->fb_k1[b]) m->fb_k1[b] = k + 1;
            }
        }
    }
    for (int b = 0; b < MVC_FB_MELS; b++) {
        if (m->fb_k0[b] >= m->fb_k1[b]) { m->fb_k0[b] = 0; m->fb_k1[b] = 0; }
    }

    /* Periodic Hann window for Vocos 640-pt iSTFT + 5-point mixed-radix twiddles */
    for (int n = 0; n < MVC_VOC_NFFT; n++) {
        m->voc_win[n] = 0.5 - 0.5 * cos(2.0 * M_PI * (double)n / (double)MVC_VOC_NFFT);
        for (int p = 0; p < 5; p++) {
            double ang = 2.0 * M_PI * (double)(n * p) / (double)MVC_VOC_NFFT;
            m->tw5_re[n][p] = cos(ang);
            m->tw5_im[n][p] = sin(ang);
        }
    }

    /* 3x polyphase 16-tap Blackman-sinc upsampler (16 -> 48 kHz) */
    const double half = 7.0;
    for (int ph = 0; ph < 3; ph++) {
        double frac = (double)ph / 3.0;
        double sum = 0.0;
        for (int k = 0; k < 16; k++) {
            double x = (double)k - half - frac;
            double sc = fabs(x) < 1e-8 ? 1.0 : sin(M_PI * x) / (M_PI * x);
            double u = 0.5 + x / 16.0;
            double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                              : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
            m->up3_sinc[ph][k] = (float)(sc * w);
            sum += sc * w;
        }
        if (fabs(sum) > 1e-9) {
            for (int k = 0; k < 16; k++) m->up3_sinc[ph][k] = (float)(m->up3_sinc[ph][k] / sum);
        }
    }
}

/* Exact 640-pt (5 x 128) inverse real FFT matching numpy.fft.irfft(spec, 640) to 1e-12 */
static void mvc_irfft640(const MeanVc2Engine *m, const float *re_in, const float *im_in, double *out640) {
    double xr[5][128], xi[5][128];
    for (int k = 0; k < 640; k++) {
        double rr, ii;
        if (k <= 320) {
            rr = (double)re_in[k];
            ii = (k == 0 || k == 320) ? 0.0 : (double)im_in[k];
        } else {
            int mk = 640 - k;
            rr = (double)re_in[mk];
            ii = -(double)im_in[mk];
        }
        int p = k % 5;
        int q = k / 5;
        xr[p][q] = rr;
        xi[p][q] = ii;
    }
    for (int p = 0; p < 5; p++) {
        n3k0_cfft_half(&m->voc_rfft, xr[p], xi[p], 1); /* includes 1/128 scaling */
    }
    for (int n = 0; n < 640; n++) {
        int q = n & 127; /* n mod 128 */
        double acc = 0.0;
        for (int p = 0; p < 5; p++) {
            acc += xr[p][q] * m->tw5_re[n][p] - xi[p][q] * m->tw5_im[n][p];
        }
        out640[n] = acc * 0.2; /* 1/5 * 1/128 = 1/640 */
    }
}

/* Exact Vocos center-trimmed ISTFT over active frame range [f_start..T) (2x faster, bit-identical on output!) */
static int mvc_vocos_istft(MeanVc2Engine *m, const float *re_bt, const float *im_bt, int T,
                           int f_start, float *out16, int out_cap) {
    if (T < 2) return 0;
    const int size = (T - 1) * MVC_VOC_HOP + MVC_VOC_NFFT;
    const int out_n = (T - 1) * MVC_VOC_HOP;
    if (out_n > out_cap) return 0;
    if (f_start < 0) f_start = 0;
    if (f_start >= T) f_start = T - 1;
    if (size > m->w_istft_cap) {
        double *ny = (double *)malloc((size_t)size * sizeof(double));
        double *ne = (double *)malloc((size_t)size * sizeof(double));
        float *nw = (float *)malloc((size_t)size * sizeof(float));
        if (!ny || !ne || !nw) { free(ny); free(ne); free(nw); return 0; }
        free(m->w_istft_y); free(m->w_istft_env); free(m->w_wav16);
        m->w_istft_y = ny; m->w_istft_env = ne; m->w_wav16 = nw;
        m->w_istft_cap = size;
    }
    double *y = m->w_istft_y;
    double *env = m->w_istft_env;
    const int base0 = f_start * MVC_VOC_HOP;
    memset(y + base0, 0, (size_t)(size - base0) * sizeof(double));
    memset(env + base0, 0, (size_t)(size - base0) * sizeof(double));
    float re_f[MVC_VOC_NB], im_f[MVC_VOC_NB];
    double frame[MVC_VOC_NFFT];
    for (int t = f_start; t < T; t++) {
        for (int b = 0; b < MVC_VOC_NB; b++) {
            re_f[b] = re_bt[b * T + t];
            im_f[b] = im_bt[b * T + t];
        }
        mvc_irfft640(m, re_f, im_f, frame);
        int base = t * MVC_VOC_HOP;
        for (int n = 0; n < MVC_VOC_NFFT; n++) {
            double w = m->voc_win[n];
            y[base + n] += frame[n] * w;
            env[base + n] += w * w;
        }
    }
    const int trim = MVC_VOC_NFFT / 2;
    int i0 = base0 - trim;
    if (i0 < 0) i0 = 0;
    if (i0 > 0) memset(out16, 0, (size_t)i0 * sizeof(float));
    for (int i = i0; i < out_n; i++) {
        double e = env[trim + i];
        double v = (e > 1e-8) ? (y[trim + i] / e) : 0.0;
        out16[i] = isfinite(v) ? (float)v : 0.0f;
    }
    return out_n;
}

/* Exact 80-bin Kaldi fbank on 16 kHz samples: wav[n16] -> out_fb[n_frames * 80] */
static int mvc_kaldi_fbank(const MeanVc2Engine *m, const float *wav16, int n16, float *out_fb, int max_frames) {
    if (n16 < MVC_FB_LEN) return 0;
    int nf = 1 + (n16 - MVC_FB_LEN) / MVC_FB_HOP;
    if (nf > max_frames) nf = max_frames;
    const double scale = (32768.0 / 32767.0) * 32768.0;
    double xbuf[MVC_FB_FFT], re[MVC_FB_FFT / 2 + 1], im[MVC_FB_FFT / 2 + 1], pw[MVC_FB_FFT / 2 + 1];
    for (int f = 0; f < nf; f++) {
        const float *s = wav16 + f * MVC_FB_HOP;
        double mean = 0.0;
        for (int j = 0; j < MVC_FB_LEN; j++) mean += (double)s[j] * scale;
        mean /= (double)MVC_FB_LEN;
        double prev = (double)s[0] * scale - mean;
        xbuf[0] = (0.03 * prev) * m->fb_win[0];
        for (int j = 1; j < MVC_FB_LEN; j++) {
            double cur = (double)s[j] * scale - mean;
            xbuf[j] = (cur - 0.97 * prev) * m->fb_win[j];
            prev = cur;
        }
        memset(xbuf + MVC_FB_LEN, 0, sizeof(double) * (MVC_FB_FFT - MVC_FB_LEN));
        n3k0_rfft_fwd(&m->fb_rfft, xbuf, re, im);
        for (int k = 0; k <= MVC_FB_FFT / 2; k++) pw[k] = re[k] * re[k] + im[k] * im[k];
        float *dst = out_fb + f * MVC_FB_MELS;
        for (int b = 0; b < MVC_FB_MELS; b++) {
            double acc = 0.0;
            const double *bk = m->fb_bank[b];
            int k0 = m->fb_k0[b], k1 = m->fb_k1[b];
            for (int k = k0; k < k1; k++) acc += pw[k] * bk[k];
            if (acc < 1.1920928955078125e-7) acc = 1.1920928955078125e-7;
            dst[b] = (float)log(acc);
        }
    }
    return nf;
}

static int mvc_has_f32_ext(const char *path) {
    if (!path) return 0;
    size_t len = strlen(path);
    if (len < 4) return 0;
    return path[len - 4] == '.' &&
           tolower((unsigned char)path[len - 3]) == 'f' &&
           path[len - 2] == '3' && path[len - 1] == '2';
}

/* Pure-C reference audio loader: reads WAV (PCM16/24/32 or IEEE-F32, any SR/ch) or explicit raw 48k .f32,
 * resamples cleanly to 16 kHz mono, trims leading/trailing silence, caps to 8 s (128000 samples). */
static int mvc_load_audio_16k(const char *path, float **out_pcm, int *out_n) {
    *out_pcm = NULL;
    *out_n = 0;
    if (!path || !path[0]) return 0;
    FILE *fp = n3k0_fopen_utf8(path, "rb");
    if (!fp) return 0;
    if (fseek(fp, 0, SEEK_END) != 0) { fclose(fp); return 0; }
    long fsz = ftell(fp);
    if (fsz <= 16 || fsz > 128 * 1024 * 1024) { fclose(fp); return 0; }
    rewind(fp);
    unsigned char *raw = (unsigned char *)malloc((size_t)fsz);
    if (!raw) { fclose(fp); return 0; }
    if (fread(raw, 1, (size_t)fsz, fp) != (size_t)fsz) { free(raw); fclose(fp); return 0; }
    fclose(fp);

    float *mono = NULL;
    int mono_n = 0;
    int src_sr = 48000;

    if (fsz >= 44 && memcmp(raw, "RIFF", 4) == 0 && memcmp(raw + 8, "WAVE", 4) == 0) {
        int fmt_tag = 0, ch = 0, bps = 0;
        const unsigned char *data_ptr = NULL;
        uint32_t data_len = 0;
        size_t off = 12;
        while (off + 8 <= (size_t)fsz) {
            uint32_t csz = (uint32_t)raw[off + 4] | ((uint32_t)raw[off + 5] << 8) |
                           ((uint32_t)raw[off + 6] << 16) | ((uint32_t)raw[off + 7] << 24);
            size_t avail = (size_t)fsz - off - 8;
            if ((size_t)csz > avail) csz = (uint32_t)avail;
            if (memcmp(raw + off, "fmt ", 4) == 0 && csz >= 16) {
                fmt_tag = raw[off + 8] | (raw[off + 9] << 8);
                ch = raw[off + 10] | (raw[off + 11] << 8);
                src_sr = (int)((uint32_t)raw[off + 12] | ((uint32_t)raw[off + 13] << 8) |
                               ((uint32_t)raw[off + 14] << 16) | ((uint32_t)raw[off + 15] << 24));
                bps = raw[off + 22] | (raw[off + 23] << 8);
                if (fmt_tag == 0xFFFE && csz >= 40) fmt_tag = raw[off + 32] | (raw[off + 33] << 8);
            } else if (memcmp(raw + off, "data", 4) == 0) {
                data_ptr = raw + off + 8;
                data_len = csz;
            }
            size_t adv = 8u + (size_t)csz + (size_t)(csz & 1u);
            if (adv > (size_t)fsz - off) break;
            off += adv;
        }
        if (data_ptr && ch >= 1 && ch <= 8 && src_sr >= 8000 && src_sr <= 192000 &&
            ((fmt_tag == 1 && (bps == 16 || bps == 24 || bps == 32)) || (fmt_tag == 3 && bps == 32))) {
            int bytes_per_samp = bps / 8;
            int frames = (int)(data_len / (uint32_t)(ch * bytes_per_samp));
            if (frames > src_sr * 15) frames = src_sr * 15; /* cap raw decode to 15 s */
            mono = (float *)malloc((size_t)frames * sizeof(float));
            if (mono) {
                for (int i = 0; i < frames; i++) {
                    double acc = 0.0;
                    for (int c = 0; c < ch; c++) {
                        const unsigned char *p = data_ptr + (size_t)(i * ch + c) * (size_t)bytes_per_samp;
                        if (fmt_tag == 3) {
                            float fv;
                            memcpy(&fv, p, 4);
                            acc += isfinite(fv) ? (double)fv : 0.0;
                        } else if (bps == 16) {
                            int16_t sv = (int16_t)((uint16_t)p[0] | ((uint16_t)p[1] << 8));
                            acc += (double)sv / 32768.0;
                        } else if (bps == 24) {
                            int32_t sv = (int32_t)((uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16));
                            if (sv & 0x800000) sv |= ~0xFFFFFF;
                            acc += (double)sv / 8388608.0;
                        } else {
                            int32_t sv = (int32_t)((uint32_t)p[0] | ((uint32_t)p[1] << 8) |
                                                   ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24));
                            acc += (double)sv / 2147483648.0;
                        }
                    }
                    mono[i] = (float)(acc / (double)ch);
                }
                mono_n = frames;
            }
        }
    } else if (mvc_has_f32_ext(path) && (fsz % 4) == 0) {
        /* Explicit raw 48 kHz mono f32 (only for .f32 files; reject arbitrary garbage!) */
        src_sr = 48000;
        mono_n = (int)(fsz / 4);
        if (mono_n > src_sr * 15) mono_n = src_sr * 15;
        mono = (float *)malloc((size_t)mono_n * sizeof(float));
        if (mono) {
            memcpy(mono, raw, (size_t)mono_n * sizeof(float));
            for (int i = 0; i < mono_n; i++) if (!isfinite(mono[i])) mono[i] = 0.0f;
        }
    }
    free(raw);
    if (!mono || mono_n < src_sr / 4) { free(mono); return 0; }

    /* Band-limited windowed-sinc resample to 16 kHz */
    int n16 = (int)floor((double)mono_n * (double)MVC_SR_IN / (double)src_sr);
    if (n16 < 1600) { free(mono); return 0; }
    float *pcm16 = (float *)malloc((size_t)n16 * sizeof(float));
    if (!pcm16) { free(mono); return 0; }
    if (src_sr == MVC_SR_IN) {
        memcpy(pcm16, mono, (size_t)n16 * sizeof(float));
    } else {
        double ratio = (double)src_sr / (double)MVC_SR_IN;
        double fc = (ratio > 1.0) ? (0.92 / ratio) : 0.92;
        int hw = (ratio > 1.0) ? (int)ceil(8.0 * ratio) : 8;
        if (hw > 48) hw = 48;
        for (int i = 0; i < n16; i++) {
            double pos = (double)i * ratio;
            int ic = (int)floor(pos);
            double acc = 0.0, wsum = 0.0;
            for (int k = -hw; k <= hw; k++) {
                int si = ic + k;
                if (si < 0 || si >= mono_n) continue;
                double x = (double)si - pos;
                double sc = fabs(x) < 1e-8 ? fc : sin(M_PI * fc * x) / (M_PI * x);
                double u = 0.5 + x / (2.0 * (double)hw + 1.0);
                double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                                  : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
                double cw = sc * w;
                acc += cw * (double)mono[si];
                wsum += cw;
            }
            pcm16[i] = (wsum > 1e-9) ? (float)(acc / wsum) : 0.0f;
        }
    }
    free(mono);

    /* Trim leading/trailing silence and cap to 8 s (128000 samples @ 16 kHz) */
    int lo = 0, hi = n16;
    while (lo + 160 < hi) {
        double sq = 0.0;
        for (int j = 0; j < 160; j++) sq += (double)pcm16[lo + j] * (double)pcm16[lo + j];
        if (sqrt(sq / 160.0) > 0.004) break;
        lo += 160;
    }
    while (hi - 160 > lo) {
        double sq = 0.0;
        for (int j = 0; j < 160; j++) sq += (double)pcm16[hi - 160 + j] * (double)pcm16[hi - 160 + j];
        if (sqrt(sq / 160.0) > 0.004) break;
        hi -= 160;
    }
    int trimmed = hi - lo;
    if (trimmed < 1600) { lo = 0; trimmed = n16; }
    if (trimmed > 16000 * 8) trimmed = 16000 * 8;
    if (lo > 0) memmove(pcm16, pcm16 + lo, (size_t)trimmed * sizeof(float));
    /* Apply exact MeanVC2 int16_scale (32768/32767) */
    const float sc16 = 32768.0f / 32767.0f;
    for (int i = 0; i < trimmed; i++) pcm16[i] *= sc16;
    *out_pcm = pcm16;
    *out_n = trimmed;
    return 1;
}

static int mvc_extract_speaker_emb(MeanVc2Engine *m, const char *spk_onnx_path, const char *ref_path,
                                   float out_emb[MVC_SPK_DIM]) {
    if (!ref_path || !ref_path[0]) return 0;
    /* Optional fast path: precomputed 256-float raw .emb file (1024 bytes) */
    FILE *fp = n3k0_fopen_utf8(ref_path, "rb");
    if (fp) {
        if (fseek(fp, 0, SEEK_END) == 0 && ftell(fp) == (long)(MVC_SPK_DIM * sizeof(float))) {
            rewind(fp);
            if (fread(out_emb, sizeof(float), MVC_SPK_DIM, fp) == MVC_SPK_DIM) {
                for (int i = 0; i < MVC_SPK_DIM; i++) {
                    if (!isfinite(out_emb[i])) out_emb[i] = 0.0f;
                }
                fclose(fp);
                return 1;
            }
        }
        fclose(fp);
    }

    float *wav16 = NULL;
    int n16 = 0;
    if (!mvc_load_audio_16k(ref_path, &wav16, &n16)) {
        n3k0_logf(N3K0_LOG_WARN, "MeanVC2 failed to load reference audio '%s'", ref_path);
        return 0;
    }

    const OrtApi *api = m->api;
    OrtSessionOptions *sopts = NULL;
    OrtSession *ssess = NULL;
    OrtValue *in_v = NULL, *out_v = NULL;
    OrtStatus *st = api->CreateSessionOptions(&sopts);
    if (!st) {
        n3k0_ort_configure_options(api, m->lib, sopts, N3K0_EP_CPU, 6);
        st = n3k0_ort_create_session_utf8(api, m->env, spk_onnx_path, sopts, &ssess);
    }
    int ok = 0;
    if (!st && ssess) {
        int64_t sh[2] = {1, n16};
        st = api->CreateTensorWithDataAsOrtValue(m->mem, wav16, (size_t)n16 * sizeof(float), sh, 2,
                                                 ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_v);
        const char *in_nm[1] = {"wave"};
        const char *out_nm[1] = {"emb"};
        if (!st) st = api->Run(ssess, NULL, in_nm, (const OrtValue *const *)&in_v, 1, out_nm, 1, &out_v);
        if (!st && out_v) {
            float *ed = NULL;
            size_t en = 0;
            int emb_chk = n3k0_ort_check_tensor(api, out_v, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, MVC_SPK_DIM, &en) &&
                          en == MVC_SPK_DIM;
            OrtStatus *es = emb_chk ? api->GetTensorMutableData(out_v, (void **)&ed) : NULL;
            if (emb_chk && !es && ed) {
                for (int i = 0; i < MVC_SPK_DIM; i++) out_emb[i] = isfinite(ed[i]) ? ed[i] : 0.0f;
                ok = 1;
            }
            mvc_consume_st(api, es);
        }
    }
    if (!ok) {
        n3k0_logf(N3K0_LOG_WARN, "MeanVC2 speaker.onnx extraction failed: %s",
                  (st && api) ? api->GetErrorMessage(st) : "invalid embedding");
    }
    mvc_consume_st(api, st);
    if (in_v) api->ReleaseValue(in_v);
    if (out_v) api->ReleaseValue(out_v);
    if (ssess) api->ReleaseSession(ssess);
    if (sopts) api->ReleaseSessionOptions(sopts);
    free(wav16);
    return ok;
}

static void mvc_reset_worker_caches(MeanVc2Engine *m) {
    if (m->att_cache) memset(m->att_cache, 0, sizeof(float) * (size_t)(6 * 4 * m->c_req_cache * 128));
    if (m->cnn_cache) memset(m->cnn_cache, 0, sizeof(float) * (size_t)(6 * 1 * 256 * 8));
    m->kv_len = 0;
    m->content_offset = (int64_t)m->c_off_init;
    m->dit_offset = 0;
    m->have_prev_bn = 0;
    m->cond_len = 0;
    m->mel_hist_len = 0;
    m->mel_pend_len = 0;
    m->have_next_noise = 0;
    m->have_sola = 0;
    memset(m->sola_tail, 0, sizeof(m->sola_tail));
    memset(m->up_hist, 0, sizeof(m->up_hist));
    m->up_pos = 0;
    m->sil_steps = 0;
}

static void mvc_release_sessions(MeanVc2Engine *m) {
    __atomic_store_n(&m->ready, 0, __ATOMIC_RELEASE);
    if (m->api) {
        if (m->sess_content) { m->api->ReleaseSession(m->sess_content); m->sess_content = NULL; }
        if (m->opts_content) { m->api->ReleaseSessionOptions(m->opts_content); m->opts_content = NULL; }
        if (m->sess_dit)     { m->api->ReleaseSession(m->sess_dit);     m->sess_dit = NULL; }
        if (m->opts_dit)     { m->api->ReleaseSessionOptions(m->opts_dit);     m->opts_dit = NULL; }
        if (m->sess_voc)     { m->api->ReleaseSession(m->sess_voc);     m->sess_voc = NULL; }
        if (m->opts_voc)     { m->api->ReleaseSessionOptions(m->opts_voc);     m->opts_voc = NULL; }
    }
    free(m->att_cache); m->att_cache = NULL;
    free(m->cnn_cache); m->cnn_cache = NULL;
    free(m->k_cache);   m->k_cache = NULL;
    free(m->v_cache);   m->v_cache = NULL;
    free(m->w_istft_y);   m->w_istft_y = NULL;
    free(m->w_istft_env); m->w_istft_env = NULL;
    free(m->w_wav16);     m->w_wav16 = NULL;
    m->w_istft_cap = 0;
    m->has_emb1 = m->has_emb2 = 0;
}

static int mvc_prime_wait48(const MeanVc2Engine *m, int preset) {
    if (!m->use_async) return 0; /* With v_right = 4 on BOTH presets, offline Step 2 balance never goes negative! */
    int all_gpu = __atomic_load_n(&m->all_gpu_pub, __ATOMIC_ACQUIRE);
    if (preset == 1) return all_gpu ? 960 : 1440;  /* 20 ms GPU / 30 ms CPU */
    /* 120ms live async Step 4/7/10 runs 2x DiT + 24f Vocos starting at 0 surplus: give 110 ms CPU / 50 ms GPU cushion */
    return all_gpu ? 2400 : 5280;
}

static int mvc_calc_latency_samples(const MeanVc2Engine *m, int preset) {
    /* Exact sample-accurate priming + cadence cushion (v_right = 4 on BOTH presets):
     *  - 120ms preset: Step 2 fires at 17520 (365 ms) + prime_wait48 (0 off / 5280 CPU / 2400 GPU)
     *  - 40ms  preset: Step 2 fires at 9840  (205 ms) + prime_wait48 (0 off / 1440 CPU / 960 GPU)
     *  + linear-phase AA FIR group delay (15 samples @ 48 kHz) */
    int step2_48 = (preset == 1) ? 9840 : 17520;
    return step2_48 + mvc_prime_wait48(m, preset) + (N3K0_AA_FIR_LEN - 1) / 2;
}

static int mvc_create_sess_ep(MeanVc2Engine *m, const char *path, int ep_pref, int cpu_threads,
                              OrtSessionOptions **out_opts, OrtSession **out_sess, int *out_ep_act) {
    OrtStatus *st = m->api->CreateSessionOptions(out_opts);
    if (st) { m->api->ReleaseStatus(st); return 0; }
    int ep = n3k0_ort_configure_options(m->api, m->lib, *out_opts, ep_pref, cpu_threads);
    st = n3k0_ort_create_session_utf8(m->api, m->env, path, *out_opts, out_sess);
    if (st && ep != N3K0_EP_ACTIVE_CPU) {
        m->api->ReleaseStatus(st);
        m->api->ReleaseSessionOptions(*out_opts); *out_opts = NULL;
        st = m->api->CreateSessionOptions(out_opts);
        if (!st) {
            ep = n3k0_ort_configure_options(m->api, m->lib, *out_opts, N3K0_EP_CPU, cpu_threads);
            st = n3k0_ort_create_session_utf8(m->api, m->env, path, *out_opts, out_sess);
        }
    }
    if (st || !*out_sess) {
        n3k0_logf(N3K0_LOG_WARN, "MeanVC2 ONNX load failed (%s): %s", path,
                  (st && m->api) ? m->api->GetErrorMessage(st) : "session error");
        mvc_consume_st(m->api, st);
        if (*out_opts) { m->api->ReleaseSessionOptions(*out_opts); *out_opts = NULL; }
        return 0;
    }
    if (out_ep_act) *out_ep_act = ep;
    return 1;
}

static int mvc_load_sync_impl(MeanVc2Engine *m, const char *model_dir, const char *ref1_path,
                              const char *ref2_path, int preset, int ep_pref,
                              int check_gen, uint32_t expected_gen) {
    pthread_mutex_lock(&m->state_lock);
    mvc_release_sessions(m);
    __atomic_store_n(&m->failed, 0, __ATOMIC_RELEASE);

    if (!model_dir || !model_dir[0] || !ref1_path || !ref1_path[0]) {
        pthread_mutex_lock(&m->ctrl_lock);
        if (!check_gen || (__atomic_load_n(&m->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !m->ctrl_stop))
            __atomic_store_n(&m->failed, 1, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&m->ctrl_lock);
        pthread_mutex_unlock(&m->state_lock);
        return 0;
    }

    int p40 = (preset == 1);
    char p_cont[2048], p_dit[2048], p_voc[2048], p_spk[2048];
    snprintf(p_cont, sizeof(p_cont), "%s/%s", model_dir, p40 ? "content_80ms.onnx" : "content_160ms.onnx");
    snprintf(p_dit, sizeof(p_dit), "%s/%s", model_dir, p40 ? "dit_40ms.onnx" : "dit_120ms.onnx");
    snprintf(p_voc, sizeof(p_voc), "%s/vocoder.onnx", model_dir);
    snprintf(p_spk, sizeof(p_spk), "%s/speaker.onnx", model_dir);

    if (!n3k0_file_exists_utf8(p_cont) || !n3k0_file_exists_utf8(p_dit) || !n3k0_file_exists_utf8(p_voc)) {
        n3k0_logf(N3K0_LOG_WARN, "MeanVC2 ONNX files missing under '%s'", model_dir);
        goto fail;
    }
    if (!m->ort_held) {
        if (!n3k0_ort_acquire(&m->api, &m->env, &m->mem, &m->lib)) goto fail;
        m->ort_held = 1;
    }

    /* Extract reference speaker embedding(s) via speaker.onnx and release speaker.onnx immediately! */
    if (!mvc_extract_speaker_emb(m, p_spk, ref1_path, m->spk_emb1)) goto fail;
    m->has_emb1 = 1;
    m->has_emb2 = (ref2_path && ref2_path[0] && mvc_extract_speaker_emb(m, p_spk, ref2_path, m->spk_emb2)) ? 1 : 0;

    int ep_cont = N3K0_EP_ACTIVE_CPU, ep_dit = N3K0_EP_ACTIVE_CPU, ep_voc = N3K0_EP_ACTIVE_CPU;
    if (!mvc_create_sess_ep(m, p_cont, ep_pref, 4, &m->opts_content, &m->sess_content, &ep_cont)) goto fail;
    if (!mvc_create_sess_ep(m, p_dit,  ep_pref, 6, &m->opts_dit,     &m->sess_dit,     &ep_dit))  goto fail;
    if (!mvc_create_sess_ep(m, p_voc,  ep_pref, 4, &m->opts_voc,     &m->sess_voc,     &ep_voc))  goto fail;
    int ep_act = (ep_dit != N3K0_EP_ACTIVE_CPU) ? ep_dit
               : ((ep_cont != N3K0_EP_ACTIVE_CPU) ? ep_cont : ep_voc);
    int any_gpu = (ep_cont != N3K0_EP_ACTIVE_CPU || ep_dit != N3K0_EP_ACTIVE_CPU || ep_voc != N3K0_EP_ACTIVE_CPU);

    m->loaded_preset = p40 ? 1 : 0;
    m->c_window    = p40 ? 11 : 19;
    m->c_stride    = p40 ? 8  : 16;
    m->c_off_init  = p40 ? 4  : 8;
    m->c_off_step  = p40 ? 2  : 4;
    m->c_req_cache = p40 ? 4  : 8;
    m->c_bn_len    = p40 ? 2  : 4;
    m->d_chunk     = p40 ? 4  : 12;
    m->d_block     = 4;
    m->v_left      = p40 ? 20 : 24;
    /* Keep 4-frame right lookahead for Vocos ConvNeXt receptive field on BOTH presets (ear-verified:
     * v_right=2 starved 40ms Vocos vowels, while v_right=4 preserves full clarity AND drops 120ms by -80 ms!) */
    m->v_right     = 4;

    m->att_cache = (float *)calloc((size_t)(6 * 4 * m->c_req_cache * 128), sizeof(float));
    m->cnn_cache = (float *)calloc((size_t)(6 * 1 * 256 * 8), sizeof(float));
    m->k_cache   = (float *)calloc((size_t)(4 * 1 * 2 * (MVC_KV_CAP + 32) * 64), sizeof(float));
    m->v_cache   = (float *)calloc((size_t)(4 * 1 * 2 * (MVC_KV_CAP + 32) * 64), sizeof(float));
    if (!m->att_cache || !m->cnn_cache || !m->k_cache || !m->v_cache) goto fail;

    /* Warmup verification whenever ANY session runs on a non-CPU EP: catch DirectML/CUDA kernel
     * failures at load time and cleanly fall back to CPU sessions instead of failing during live audio. */
    if (any_gpu) {
        const OrtApi *api = m->api;
        int warm_ok = 1;
        /* 1. Content encoder warmup */
        {
            float wfb[24 * MVC_FB_MELS] = {0};
            int64_t off_c = m->c_off_init;
            int64_t sh_fb[3] = {1, m->c_window, MVC_FB_MELS};
            int64_t sh_att[4] = {6, 4, m->c_req_cache, 128};
            int64_t sh_cnn[4] = {6, 1, 256, 8};
            OrtValue *ci[4] = {0}, *co[3] = {0};
            const char *cin[4] = {"fbank", "offset", "att_cache", "cnn_cache"};
            const char *cout[3] = {"bn", "att_cache_out", "cnn_cache_out"};
            OrtStatus *ws = api->CreateTensorWithDataAsOrtValue(
                m->mem, wfb, (size_t)(m->c_window * MVC_FB_MELS) * sizeof(float), sh_fb, 3,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ci[0]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(m->mem, &off_c, sizeof(off_c), NULL, 0,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &ci[1]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(
                m->mem, m->att_cache, (size_t)(6 * 4 * m->c_req_cache * 128) * sizeof(float), sh_att, 4,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ci[2]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(
                m->mem, m->cnn_cache, (size_t)(6 * 1 * 256 * 8) * sizeof(float), sh_cnn, 4,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ci[3]);
            if (!ws) ws = api->Run(m->sess_content, NULL, cin, (const OrtValue *const *)ci, 4, cout, 3, co);
            if (ws || !co[0]) warm_ok = 0;
            mvc_consume_st(api, ws);
            for (int q = 0; q < 4; q++) if (ci[q]) api->ReleaseValue(ci[q]);
            for (int q = 0; q < 3; q++) if (co[q]) api->ReleaseValue(co[q]);
        }
        /* 2. DiT 2-step warmup with exact runtime length L = d_chunk + d_block (cold P=0 and cached P=d_chunk) */
        for (int wstep = 0; wstep < 2 && warm_ok; wstep++) {
            const int L = m->d_chunk + m->d_block;
            const int64_t P = (wstep == 0) ? 0 : (int64_t)m->d_chunk;
            float wx[16 * MVC_FB_MELS] = {0};
            float wc[16 * MVC_BN_DIM] = {0};
            float wt = 1.0f, wr = 0.0f;
            int64_t off_d = P;
            int64_t sh_x[3] = {1, L, MVC_FB_MELS}, sh_tr[1] = {1}, sh_c[3] = {1, L, MVC_BN_DIM};
            int64_t sh_s[2] = {1, MVC_SPK_DIM}, sh_kv[5] = {4, 1, 2, P, 64};
            size_t kv_bytes = (size_t)(4 * 1 * 2 * (size_t)P * 64) * sizeof(float);
            OrtValue *di[8] = {0}, *do_[3] = {0};
            const char *din[8] = {"x", "t", "r", "cond", "spk", "offset", "k_cache", "v_cache"};
            const char *dout[3] = {"u", "k_cache_out", "v_cache_out"};
            OrtStatus *ws = api->CreateTensorWithDataAsOrtValue(
                m->mem, wx, (size_t)(L * MVC_FB_MELS) * sizeof(float), sh_x, 3,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &di[0]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(m->mem, &wt, sizeof(float), sh_tr, 1,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &di[1]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(m->mem, &wr, sizeof(float), sh_tr, 1,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &di[2]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(
                m->mem, wc, (size_t)(L * MVC_BN_DIM) * sizeof(float), sh_c, 3,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &di[3]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(
                m->mem, m->spk_emb1, sizeof(m->spk_emb1), sh_s, 2,
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &di[4]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(m->mem, &off_d, sizeof(off_d), NULL, 0,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &di[5]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(m->mem, m->k_cache, kv_bytes, sh_kv, 5,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &di[6]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(m->mem, m->v_cache, kv_bytes, sh_kv, 5,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &di[7]);
            if (!ws) ws = api->Run(m->sess_dit, NULL, din, (const OrtValue *const *)di, 8, dout, 3, do_);
            if (ws || !do_[0]) warm_ok = 0;
            mvc_consume_st(api, ws);
            for (int q = 0; q < 8; q++) if (di[q]) api->ReleaseValue(di[q]);
            for (int q = 0; q < 3; q++) if (do_[q]) api->ReleaseValue(do_[q]);
        }
        /* 3. Vocos warmup */
        if (warm_ok) {
            float wmel[MVC_FB_MELS * 8] = {0};
            int64_t sh_v[3] = {1, MVC_FB_MELS, 8};
            OrtValue *vi = NULL, *vo[2] = {0};
            const char *vin[1] = {"mel"}, *vout[2] = {"real", "imag"};
            OrtStatus *ws = api->CreateTensorWithDataAsOrtValue(m->mem, wmel, sizeof(wmel), sh_v, 3,
                                                                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &vi);
            if (!ws) ws = api->Run(m->sess_voc, NULL, vin, (const OrtValue *const *)&vi, 1, vout, 2, vo);
            if (ws || !vo[0] || !vo[1]) warm_ok = 0;
            mvc_consume_st(api, ws);
            if (vi) api->ReleaseValue(vi);
            for (int q = 0; q < 2; q++) if (vo[q]) api->ReleaseValue(vo[q]);
        }
        if (!warm_ok) {
            n3k0_logf(N3K0_LOG_WARN, "MeanVC2 warmup failed on %s; falling back to CPU sessions",
                      n3k0_ort_ep_name(ep_act));
            if (m->sess_content) { api->ReleaseSession(m->sess_content); m->sess_content = NULL; }
            if (m->opts_content) { api->ReleaseSessionOptions(m->opts_content); m->opts_content = NULL; }
            if (m->sess_dit)     { api->ReleaseSession(m->sess_dit);     m->sess_dit = NULL; }
            if (m->opts_dit)     { api->ReleaseSessionOptions(m->opts_dit);     m->opts_dit = NULL; }
            if (m->sess_voc)     { api->ReleaseSession(m->sess_voc);     m->sess_voc = NULL; }
            if (m->opts_voc)     { api->ReleaseSessionOptions(m->opts_voc);     m->opts_voc = NULL; }
            if (!mvc_create_sess_ep(m, p_cont, N3K0_EP_CPU, 4, &m->opts_content, &m->sess_content, &ep_cont)) goto fail;
            if (!mvc_create_sess_ep(m, p_dit,  N3K0_EP_CPU, 6, &m->opts_dit,     &m->sess_dit,     &ep_dit))  goto fail;
            if (!mvc_create_sess_ep(m, p_voc,  N3K0_EP_CPU, 4, &m->opts_voc,     &m->sess_voc,     &ep_voc))  goto fail;
            ep_act = N3K0_EP_ACTIVE_CPU;
        }
    }

    mvc_reset_worker_caches(m);
    m->warned_run = 0;
    int all_gpu = (ep_cont != N3K0_EP_ACTIVE_CPU && ep_dit != N3K0_EP_ACTIVE_CPU && ep_voc != N3K0_EP_ACTIVE_CPU);
    __atomic_store_n(&m->all_gpu_pub, all_gpu, __ATOMIC_RELEASE);
    __atomic_store_n(&m->ep_active_pub, ep_act, __ATOMIC_RELEASE);
    __atomic_store_n(&m->loaded_preset_pub, m->loaded_preset, __ATOMIC_RELEASE);
    if (!check_gen) {
        m->rt_preset = m->loaded_preset;
        m->rt_c_window = m->c_window;
        m->rt_c_stride = m->c_stride;
    }
    __atomic_store_n(&m->latency_samples, mvc_calc_latency_samples(m, m->loaded_preset), __ATOMIC_RELEASE);

    pthread_mutex_lock(&m->ctrl_lock);
    if (check_gen && (__atomic_load_n(&m->ctrl_gen, __ATOMIC_ACQUIRE) != expected_gen || m->ctrl_stop)) {
        pthread_mutex_unlock(&m->ctrl_lock);
        mvc_release_sessions(m);
        pthread_mutex_unlock(&m->state_lock);
        return 0;
    }
    __atomic_add_fetch(&m->load_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&m->ready, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&m->failed, 0, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&m->ctrl_lock);
    n3k0_logf(N3K0_LOG_INFO, "MeanVC2 Zero-Shot Streaming ready (preset=%s, ep=%s, morph=%s)",
              p40 ? "40ms" : "120ms", n3k0_ort_ep_name(ep_act), m->has_emb2 ? "dual-ref" : "single-ref");
    pthread_mutex_unlock(&m->state_lock);
    return 1;

fail:
    mvc_release_sessions(m);
    pthread_mutex_lock(&m->ctrl_lock);
    if (!check_gen || (__atomic_load_n(&m->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !m->ctrl_stop))
        __atomic_store_n(&m->failed, 1, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&m->ctrl_lock);
    pthread_mutex_unlock(&m->state_lock);
    return 0;
}

/* Run Vocos on [left_hist + n_emit + v_right] converged mel frames + spring-centered SOLA -> 16k -> 48k */
static int mvc_run_vocos_chunk(MeanVc2Engine *m, int n_emit, float *out48, int out_cap) {
    const int n_left = (m->mel_hist_len < m->v_left) ? m->mel_hist_len : m->v_left;
    const int n_right = m->v_right;
    const int T = n_left + n_emit + n_right;
    if (T < 4 || n_emit <= 0 || n_emit * 160 * 3 > out_cap) return 0;

    /* Build transposed [1, 80, T] mel tensor: mel = (x + 1) / 2 */
    float mel_t[MVC_FB_MELS * (MVC_MEL_HIST_CAP + MVC_MEL_PEND_CAP)];
    for (int t = 0; t < T; t++) {
        const float *src;
        if (t < n_left) {
            src = m->mel_hist[m->mel_hist_len - n_left + t];
        } else {
            src = m->mel_pend[t - n_left];
        }
        for (int b = 0; b < MVC_FB_MELS; b++) {
            mel_t[b * T + t] = 0.5f * (src[b] + 1.0f);
        }
    }

    const OrtApi *api = m->api;
    int64_t sh[3] = {1, MVC_FB_MELS, T};
    OrtValue *in_v = NULL;
    OrtValue *outs[2] = {NULL, NULL};
    const char *in_nm[1] = {"mel"};
    const char *out_nm[2] = {"real", "imag"};
    OrtStatus *st = api->CreateTensorWithDataAsOrtValue(m->mem, mel_t, (size_t)(MVC_FB_MELS * T) * sizeof(float),
                                                         sh, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_v);
    if (!st) st = api->Run(m->sess_voc, NULL, in_nm, (const OrtValue *const *)&in_v, 1, out_nm, 2, outs);

    int emitted48 = 0;
    if (!st && outs[0] && outs[1]) {
        const size_t need_spec = (size_t)MVC_VOC_NB * (size_t)T;
        float *re_d = NULL, *im_d = NULL;
        int chk = n3k0_ort_check_tensor(api, outs[0], ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, need_spec, NULL) &&
                  n3k0_ort_check_tensor(api, outs[1], ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, need_spec, NULL);
        OrtStatus *s1 = chk ? api->GetTensorMutableData(outs[0], (void **)&re_d) : NULL;
        OrtStatus *s2 = (chk && !s1) ? api->GetTensorMutableData(outs[1], (void **)&im_d) : NULL;
        if (chk && !s1 && !s2 && re_d && im_d) {
            const int wav_cap = (T - 1) * MVC_VOC_HOP + MVC_VOC_NFFT;
            int wav_n = 0;
            /* Ensure preallocated scratch buffer fits T (zero malloc in steady state!) */
            if (wav_cap > m->w_istft_cap) {
                double *ny = (double *)malloc((size_t)wav_cap * sizeof(double));
                double *ne = (double *)malloc((size_t)wav_cap * sizeof(double));
                float *nw = (float *)malloc((size_t)wav_cap * sizeof(float));
                if (ny && ne && nw) {
                    free(m->w_istft_y); free(m->w_istft_env); free(m->w_wav16);
                    m->w_istft_y = ny; m->w_istft_env = ne; m->w_wav16 = nw;
                    m->w_istft_cap = wav_cap;
                } else {
                    free(ny); free(ne); free(nw);
                }
            }
            float *wav16 = m->w_wav16;
            if (wav16 && m->w_istft_cap >= wav_cap) {
                const int f_start = (n_left > 4) ? (n_left - 4) : 0;
                wav_n = mvc_vocos_istft(m, re_d, im_d, T, f_start, wav16, wav_cap);
                int s0 = n_left * MVC_VOC_HOP;
                int n16_out = n_emit * MVC_VOC_HOP;
                int best_d = 0;
                int was_have_sola = m->have_sola;
                if (was_have_sola && s0 >= MVC_SOLA_HALF && s0 + MVC_SOLA_HALF + MVC_SOLA_LEN <= wav_n) {
                    float te = 0.0f;
                    for (int i = 0; i < MVC_SOLA_LEN; i++) te += m->sola_tail[i] * m->sola_tail[i];
                    if (te > 1e-8f) {
                        float te2 = 0.0f;
                        for (int i = 0; i < MVC_SOLA_LEN; i += 2) te2 += m->sola_tail[i] * m->sola_tail[i];
                        float best_sc = -2.0f;
                        for (int pass = 0; pass < 2; pass++) {
                            int lo = pass ? (best_d - 1) : -MVC_SOLA_HALF;
                            int hi = pass ? (best_d + 1) : MVC_SOLA_HALF;
                            int step = pass ? 1 : 2;
                            int istr = pass ? 1 : 2;
                            float te_u = pass ? te : te2;
                            if (lo < -MVC_SOLA_HALF) lo = -MVC_SOLA_HALF;
                            if (hi > MVC_SOLA_HALF) hi = MVC_SOLA_HALF;
                            for (int d = lo; d <= hi; d += step) {
                                const float *cand = wav16 + s0 + d;
                                float dot = 0.0f, ce = 0.0f;
                                for (int i = 0; i < MVC_SOLA_LEN; i += istr) {
                                    float c = cand[i];
                                    dot += m->sola_tail[i] * c;
                                    ce += c * c;
                                }
                                float cc = dot / sqrtf(te_u * ce + 1e-12f);
                                float dn = (float)d / (float)MVC_SOLA_HALF;
                                float sc = cc - 0.05f * dn * dn;
                                if (sc > best_sc) { best_sc = sc; best_d = d; }
                            }
                        }
                        if (best_sc < 0.20f) best_d = 0;
                    }
                }
                int sidx = s0 + best_d;
                if (sidx < 0) sidx = 0;
                if (sidx + n16_out > wav_n) sidx = wav_n - n16_out;
                if (sidx < 0) sidx = 0;

                float seg16[MVC_MAX_OUT48 / 3 + 16];
                for (int i = 0; i < n16_out; i++) {
                    float v = (sidx + i < wav_n) ? wav16[sidx + i] : 0.0f;
                    seg16[i] = isfinite(v) ? v : 0.0f;
                }
                if (was_have_sola && n16_out >= MVC_SOLA_LEN) {
                    for (int i = 0; i < MVC_SOLA_LEN; i++) {
                        float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(MVC_SOLA_LEN - 1));
                        seg16[i] = m->sola_tail[i] * (1.0f - a) + seg16[i] * a;
                    }
                } else if (!was_have_sola) {
                    /* Soft 2 ms onset fade-in after silence bypass eliminates wake-up click */
                    const int f_on = (32 < n16_out) ? 32 : n16_out;
                    for (int i = 0; i < f_on; i++) {
                        float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(f_on > 1 ? (f_on - 1) : 1));
                        seg16[i] *= a;
                    }
                }
                if (sidx + n16_out + MVC_SOLA_LEN <= wav_n) {
                    for (int i = 0; i < MVC_SOLA_LEN; i++) {
                        float v = wav16[sidx + n16_out + i];
                        m->sola_tail[i] = isfinite(v) ? v : 0.0f;
                    }
                    m->have_sola = 1;
                } else {
                    m->have_sola = 0;
                }

                /* Continuous 16 -> 48 kHz 3x polyphase 16-tap Blackman-sinc upsampling (doubled ring!) */
                for (int i = 0; i < n16_out; i++) {
                    m->up_hist[m->up_pos] = seg16[i];
                    m->up_hist[m->up_pos + 16] = seg16[i];
                    m->up_pos = (m->up_pos + 1) & 15;
                    const float *uh = m->up_hist + m->up_pos;
                    for (int ph = 0; ph < 3; ph++) {
                        const float *cf = m->up3_sinc[ph];
                        float acc = 0.0f;
                        for (int k = 0; k < 16; k++) acc += cf[k] * uh[k];
                        out48[emitted48++] = acc;
                    }
                }
            }
        }
        mvc_consume_st(api, s1);
        mvc_consume_st(api, s2);
    }
    mvc_consume_st(api, st);
    if (in_v) api->ReleaseValue(in_v);
    if (outs[0]) api->ReleaseValue(outs[0]);
    if (outs[1]) api->ReleaseValue(outs[1]);
    return emitted48;
}

/* Execute one full streaming MeanVC2 step (content -> 4x upsample -> DiT mean-flow -> Vocos SOLA -> 48k) */
static int mvc_infer_step(MeanVc2Engine *m, const float *in16, int n16, const MeanVcCtl *ctl,
                          float *out48, int out_cap) {
    pthread_mutex_lock(&m->state_lock);
    if (!__atomic_load_n(&m->ready, __ATOMIC_ACQUIRE) || !m->sess_content || !m->sess_dit || !m->sess_voc) {
        pthread_mutex_unlock(&m->state_lock);
        return 0;
    }

    const int stride16 = m->c_stride * MVC_FB_HOP;
    const int expected48 = stride16 * 3;
    double sq = 0.0;
    int check_n = (n16 < stride16) ? n16 : stride16;
    for (int i = n16 - check_n; i < n16; i++) sq += (double)in16[i] * (double)in16[i];
    double rms = sqrt(sq / (double)(check_n > 0 ? check_n : 1));
    double sil_thr = (ctl->silence_thr > 0.0004) ? ctl->silence_thr : 0.0008;
    int sil_lim = (m->loaded_preset == 1) ? 20 : 12; /* ~1.6-1.9 s sustained dead silence */
    if (rms < sil_thr) {
        /* Use worker-owned (kv_len > 0 || mel_hist_len > 0) — NEVER read RT-owned m->primed (data race!) */
        if (++m->sil_steps >= sil_lim && (m->kv_len > 0 || m->mel_hist_len > 0)) {
            /* Long dead silence: save 100% CPU without disturbing cond/mel cadence alignment! */
            int n_zero = (expected48 <= out_cap) ? expected48 : out_cap;
            memset(out48, 0, (size_t)n_zero * sizeof(float));
            if (m->sil_steps == sil_lim) {
                /* Smoothly fade out SOLA tail + flush 16 zero taps through 3x upsampler so dead-silence entry never clicks! */
                if (m->have_sola && n_zero >= (MVC_SOLA_LEN + 16) * 3) {
                    int em = 0;
                    for (int i = 0; i < MVC_SOLA_LEN + 16; i++) {
                        float s16 = 0.0f;
                        if (i < MVC_SOLA_LEN) {
                            float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(MVC_SOLA_LEN - 1));
                            s16 = m->sola_tail[i] * (1.0f - a);
                        }
                        m->up_hist[m->up_pos] = s16;
                        m->up_hist[m->up_pos + 16] = s16;
                        m->up_pos = (m->up_pos + 1) & 15;
                        const float *uh = m->up_hist + m->up_pos;
                        for (int ph = 0; ph < 3 && em < n_zero; ph++) {
                            const float *cf = m->up3_sinc[ph];
                            float acc = 0.0f;
                            for (int k = 0; k < 16; k++) acc += cf[k] * uh[k];
                            out48[em++] = acc;
                        }
                    }
                }
                m->kv_len = 0;
                m->dit_offset = 0;
                m->have_sola = 0;
                m->have_next_noise = 0;
                memset(m->sola_tail, 0, sizeof(m->sola_tail));
            }
            pthread_mutex_unlock(&m->state_lock);
            return n_zero;
        }
    } else {
        m->sil_steps = 0;
    }

    double t0 = mvc_now_ms();
    const OrtApi *api = m->api;

    /* 1. Exact 80-bin Kaldi fbank [1, c_window, 80] */
    float fbank[24 * MVC_FB_MELS];
    int nf = mvc_kaldi_fbank(m, in16, n16, fbank, m->c_window);
    if (nf < m->c_window) {
        pthread_mutex_unlock(&m->state_lock);
        return 0;
    }

    /* 2. Streaming FastU2++ Content Encoder */
    int64_t sh_fb[3] = {1, m->c_window, MVC_FB_MELS};
    int64_t sh_att[4] = {6, 4, m->c_req_cache, 128};
    int64_t sh_cnn[4] = {6, 1, 256, 8};
    int64_t off_c = m->content_offset;
    OrtValue *c_ins[4] = {NULL, NULL, NULL, NULL};
    OrtValue *c_outs[3] = {NULL, NULL, NULL};
    const char *c_in_nm[4] = {"fbank", "offset", "att_cache", "cnn_cache"};
    const char *c_out_nm[3] = {"bn", "att_cache_out", "cnn_cache_out"};

    OrtStatus *st = api->CreateTensorWithDataAsOrtValue(m->mem, fbank, (size_t)(m->c_window * MVC_FB_MELS) * sizeof(float),
                                                        sh_fb, 3, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &c_ins[0]);
    if (!st) st = api->CreateTensorWithDataAsOrtValue(m->mem, &off_c, sizeof(off_c), NULL, 0,
                                                      ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &c_ins[1]);
    if (!st) st = api->CreateTensorWithDataAsOrtValue(m->mem, m->att_cache,
                                                      (size_t)(6 * 4 * m->c_req_cache * 128) * sizeof(float),
                                                      sh_att, 4, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &c_ins[2]);
    if (!st) st = api->CreateTensorWithDataAsOrtValue(m->mem, m->cnn_cache,
                                                      (size_t)(6 * 1 * 256 * 8) * sizeof(float),
                                                      sh_cnn, 4, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &c_ins[3]);
    if (!st) st = api->Run(m->sess_content, NULL, c_in_nm, (const OrtValue *const *)c_ins, 4, c_out_nm, 3, c_outs);

    int total_emitted = 0;
    if (!st && c_outs[0] && c_outs[1] && c_outs[2]) {
        const size_t need_bn  = (size_t)m->c_bn_len * (size_t)MVC_BN_DIM;
        const size_t need_att = (size_t)(6 * 4 * m->c_req_cache * 128);
        const size_t need_cnn = (size_t)(6 * 1 * 256 * 8);
        float *bn_d = NULL, *att_d = NULL, *cnn_d = NULL;
        int c_chk = n3k0_ort_check_tensor(api, c_outs[0], ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, need_bn, NULL) &&
                    n3k0_ort_check_tensor(api, c_outs[1], ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, need_att, NULL) &&
                    n3k0_ort_check_tensor(api, c_outs[2], ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, need_cnn, NULL);
        OrtStatus *s1 = c_chk ? api->GetTensorMutableData(c_outs[0], (void **)&bn_d) : NULL;
        OrtStatus *s2 = (c_chk && !s1) ? api->GetTensorMutableData(c_outs[1], (void **)&att_d) : NULL;
        OrtStatus *s3 = (c_chk && !s1 && !s2) ? api->GetTensorMutableData(c_outs[2], (void **)&cnn_d) : NULL;
        if (c_chk && !s1 && !s2 && !s3 && bn_d && att_d && cnn_d) {
            memcpy(m->att_cache, att_d, sizeof(float) * (size_t)(6 * 4 * m->c_req_cache * 128));
            memcpy(m->cnn_cache, cnn_d, sizeof(float) * (size_t)(6 * 1 * 256 * 8));
            m->content_offset += (int64_t)m->c_off_step;

            /* 3. Boundary-continuous 4x linear upsampling -> 100 Hz cond_fifo */
            const int t_bn = m->c_bn_len;
            const int n_up = 4 * t_bn;
            for (int u = 0; u < n_up && m->cond_len < MVC_COND_CAP; u++) {
                float *dst = m->cond_fifo[m->cond_len++];
                if (!m->have_prev_bn) {
                    if (t_bn == 1) {
                        memcpy(dst, bn_d, sizeof(float) * MVC_BN_DIM);
                    } else {
                        double pos = (double)u * (double)(t_bn - 1) / (double)(n_up - 1);
                        int i0 = (int)floor(pos);
                        if (i0 > t_bn - 2) i0 = t_bn - 2;
                        float w = (float)(pos - (double)i0), iw = 1.0f - w;
                        const float *a = bn_d + (size_t)i0 * MVC_BN_DIM;
                        const float *b = bn_d + (size_t)(i0 + 1) * MVC_BN_DIM;
                        for (int d = 0; d < MVC_BN_DIM; d++) dst[d] = iw * a[d] + w * b[d];
                    }
                } else {
                    double pos = ((double)u + 1.0) * 0.25; /* 0.25 .. t_bn */
                    int i0 = (int)floor(pos);
                    if (i0 > t_bn - 1) i0 = t_bn - 1;
                    float w = (float)(pos - (double)i0), iw = 1.0f - w;
                    const float *a = (i0 == 0) ? m->prev_bn : (bn_d + (size_t)(i0 - 1) * MVC_BN_DIM);
                    const float *b = bn_d + (size_t)i0 * MVC_BN_DIM;
                    for (int d = 0; d < MVC_BN_DIM; d++) dst[d] = iw * a[d] + w * b[d];
                }
            }
            memcpy(m->prev_bn, bn_d + (size_t)(t_bn - 1) * MVC_BN_DIM, sizeof(float) * MVC_BN_DIM);
            m->have_prev_bn = 1;

            /* Build active speaker embedding (instant zero-cost dual-reference morphing!) */
            float spk[MVC_SPK_DIM];
            if (m->has_emb2 && ctl->morph > 0.01) {
                float mf = (float)clampd(ctl->morph, 0.0, 1.0), imf = 1.0f - mf;
                double n1 = 0.0, n2 = 0.0, nm = 0.0;
                for (int d = 0; d < MVC_SPK_DIM; d++) {
                    n1 += (double)m->spk_emb1[d] * (double)m->spk_emb1[d];
                    n2 += (double)m->spk_emb2[d] * (double)m->spk_emb2[d];
                    spk[d] = imf * m->spk_emb1[d] + mf * m->spk_emb2[d];
                    nm += (double)spk[d] * (double)spk[d];
                }
                double tgt_n = sqrt((double)imf * n1 + (double)mf * n2);
                float sc = (nm > 1e-12) ? (float)(tgt_n / sqrt(nm)) : 1.0f;
                for (int d = 0; d < MVC_SPK_DIM; d++) spk[d] *= sc;
            } else {
                memcpy(spk, m->spk_emb1, sizeof(spk));
            }

            /* 4. Chunked Causal MeanFlow DiT (2..4 ODE steps, bounded KV cache = 96 frames) */
            const int L = m->d_chunk + m->d_block;
            int steps = ctl->steps;
            if (steps < 2) steps = 2;
            if (steps > 4) steps = 4;

            while (m->cond_len >= L) {
                float x[16 * MVC_FB_MELS];
                float cond_w[16 * MVC_BN_DIM];
                for (int f = 0; f < L; f++) {
                    memcpy(cond_w + f * MVC_BN_DIM, m->cond_fifo[f], sizeof(float) * MVC_BN_DIM);
                    if (f < m->d_block && m->have_next_noise) {
                        /* Reuse exact lookahead Gaussian noise from previous chunk (matches MeanVC2 FRC!) */
                        memcpy(x + f * MVC_FB_MELS, m->next_noise[f], sizeof(float) * MVC_FB_MELS);
                    } else {
                        for (int b = 0; b < MVC_FB_MELS; b++) x[f * MVC_FB_MELS + b] = mvc_randn(&m->rng);
                    }
                }
                /* Save this chunk's lookahead noise [d_chunk .. d_chunk + d_block - 1] for next chunk */
                for (int f = 0; f < m->d_block && f < 4; f++) {
                    memcpy(m->next_noise[f], x + (m->d_chunk + f) * MVC_FB_MELS, sizeof(float) * MVC_FB_MELS);
                }
                m->have_next_noise = 1;

                int dit_ok = 1;
                float t_val = 1.0f, r_val = 0.0f;
                int64_t sh_x[3] = {1, L, MVC_FB_MELS};
                int64_t sh_tr[1] = {1};
                int64_t sh_c[3] = {1, L, MVC_BN_DIM};
                int64_t sh_s[2] = {1, MVC_SPK_DIM};
                int64_t sh_kv[5] = {4, 1, 2, m->kv_len, 64};
                int64_t off_d = m->dit_offset;
                OrtValue *d_ins[8] = {0};
                const char *d_in_nm[8] = {"x", "t", "r", "cond", "spk", "offset", "k_cache", "v_cache"};
                const char *d_out_nm[3] = {"u", "k_cache_out", "v_cache_out"};

                /* Wrap all 8 input buffers ONCE outside the ODE loop (zero OrtValue allocs per step!) */
                OrtStatus *prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, x, (size_t)(L * MVC_FB_MELS) * sizeof(float), sh_x, 3,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &d_ins[0]);
                if (!prep_ds) prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, &t_val, sizeof(float), sh_tr, 1, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &d_ins[1]);
                if (!prep_ds) prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, &r_val, sizeof(float), sh_tr, 1, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &d_ins[2]);
                if (!prep_ds) prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, cond_w, (size_t)(L * MVC_BN_DIM) * sizeof(float), sh_c, 3,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &d_ins[3]);
                if (!prep_ds) prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, spk, sizeof(spk), sh_s, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &d_ins[4]);
                if (!prep_ds) prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, &off_d, sizeof(off_d), NULL, 0, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &d_ins[5]);
                if (!prep_ds) prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, m->k_cache, (size_t)(4 * 2 * m->kv_len * 64) * sizeof(float),
                    sh_kv, 5, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &d_ins[6]);
                if (!prep_ds) prep_ds = api->CreateTensorWithDataAsOrtValue(
                    m->mem, m->v_cache, (size_t)(4 * 2 * m->kv_len * 64) * sizeof(float),
                    sh_kv, 5, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &d_ins[7]);
                if (prep_ds) {
                    dit_ok = 0;
                    mvc_consume_st(api, prep_ds);
                }

                for (int si = 0; si < steps && dit_ok; si++) {
                    t_val = 1.0f - (float)si / (float)steps;
                    r_val = 1.0f - (float)(si + 1) / (float)steps;
                    OrtValue *d_outs[3] = {0};
                    OrtStatus *ds = api->Run(m->sess_dit, NULL, d_in_nm, (const OrtValue *const *)d_ins, 8,
                                             d_out_nm, 3, d_outs);

                    if (!ds && d_outs[0] && d_outs[1] && d_outs[2]) {
                        float *ud = NULL;
                        int u_chk = n3k0_ort_check_tensor(api, d_outs[0], ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                                                          (size_t)(L * MVC_FB_MELS), NULL);
                        OrtStatus *us = u_chk ? api->GetTensorMutableData(d_outs[0], (void **)&ud) : NULL;
                        if (u_chk && !us && ud) {
                            float dt = t_val - r_val;
                            for (int q = 0; q < L * MVC_FB_MELS; q++) x[q] -= dt * ud[q];
                        } else {
                            dit_ok = 0;
                        }
                        mvc_consume_st(api, us);
                        /* Copy final ODE step's KV directly into m->k_cache/v_cache after validating BOTH K & V! */
                        if (si == steps - 1 && dit_ok) {
                            OrtTensorTypeAndShapeInfo *ki = NULL, *vi = NULL;
                            ONNXTensorElementDataType ket = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
                            ONNXTensorElementDataType vet = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
                            int64_t kdims[5] = {0}, vdims[5] = {0};
                            size_t knd = 0, vnd = 0;
                            float *kd = NULL, *vd = NULL;
                            OrtStatus *ks_t = api->GetTensorTypeAndShape(d_outs[1], &ki);
                            if (!ks_t && ki) {
                                mvc_consume_st(api, api->GetTensorElementType(ki, &ket));
                                mvc_consume_st(api, api->GetDimensionsCount(ki, &knd));
                                if (knd == 5) mvc_consume_st(api, api->GetDimensions(ki, kdims, 5));
                                api->ReleaseTensorTypeAndShapeInfo(ki);
                            }
                            mvc_consume_st(api, ks_t);
                            OrtStatus *vs_t = api->GetTensorTypeAndShape(d_outs[2], &vi);
                            if (!vs_t && vi) {
                                mvc_consume_st(api, api->GetTensorElementType(vi, &vet));
                                mvc_consume_st(api, api->GetDimensionsCount(vi, &vnd));
                                if (vnd == 5) mvc_consume_st(api, api->GetDimensions(vi, vdims, 5));
                                api->ReleaseTensorTypeAndShapeInfo(vi);
                            }
                            mvc_consume_st(api, vs_t);
                            int kv_chk = ket == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT &&
                                         vet == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT &&
                                         knd == 5 && vnd == 5 &&
                                         kdims[0] == 4 && kdims[1] == 1 && kdims[2] == 2 && kdims[3] >= 0 && kdims[4] == 64 &&
                                         vdims[0] == 4 && vdims[1] == 1 && vdims[2] == 2 && vdims[3] == kdims[3] && vdims[4] == 64;
                            OrtStatus *ks_d = kv_chk ? api->GetTensorMutableData(d_outs[1], (void **)&kd) : NULL;
                            OrtStatus *vs_d = (kv_chk && !ks_d) ? api->GetTensorMutableData(d_outs[2], (void **)&vd) : NULL;
                            if (kv_chk && !ks_d && !vs_d && kd && vd) {
                                int new_p = (int)kdims[3];
                                int keep_p = (new_p > MVC_KV_CAP) ? MVC_KV_CAP : new_p;
                                int skip_p = new_p - keep_p;
                                for (int h = 0; h < 8; h++) {
                                    const float *ks = kd + ((size_t)h * (size_t)new_p + (size_t)skip_p) * 64u;
                                    const float *vs = vd + ((size_t)h * (size_t)new_p + (size_t)skip_p) * 64u;
                                    float *kdst = m->k_cache + (size_t)h * (size_t)keep_p * 64u;
                                    float *vdst = m->v_cache + (size_t)h * (size_t)keep_p * 64u;
                                    memcpy(kdst, ks, (size_t)keep_p * 64u * sizeof(float));
                                    memcpy(vdst, vs, (size_t)keep_p * 64u * sizeof(float));
                                }
                                m->kv_len = keep_p;
                            }
                            mvc_consume_st(api, ks_d);
                            mvc_consume_st(api, vs_d);
                        }
                    } else {
                        dit_ok = 0;
                        if (!m->warned_run) {
                            n3k0_logf(N3K0_LOG_WARN, "MeanVC2 DiT inference failed: %s",
                                      (ds && api) ? api->GetErrorMessage(ds) : "tensor error");
                            m->warned_run = 1;
                        }
                    }
                    mvc_consume_st(api, ds);
                    for (int q = 0; q < 3; q++) if (d_outs[q]) api->ReleaseValue(d_outs[q]);
                }
                for (int q = 0; q < 8; q++) if (d_ins[q]) api->ReleaseValue(d_ins[q]);

                /* Advance cond_fifo by d_chunk */
                memmove(m->cond_fifo, m->cond_fifo + m->d_chunk,
                        (size_t)(m->cond_len - m->d_chunk) * sizeof(m->cond_fifo[0]));
                m->cond_len -= m->d_chunk;
                m->dit_offset += (int64_t)m->d_chunk;

                /* Append converged d_chunk mel frames to mel_pend */
                if (dit_ok) {
                    for (int f = 0; f < m->d_chunk && m->mel_pend_len < MVC_MEL_PEND_CAP; f++) {
                        memcpy(m->mel_pend[m->mel_pend_len++], x + f * MVC_FB_MELS, sizeof(float) * MVC_FB_MELS);
                    }
                }
            }
            /* 5. Coalesced single-pass Vocos emission across ALL converged frames ready in this step!
             *    Cuts Vocos CPU & SOLA seam count in half on 40ms (8 frames = 80ms) and by 33% on 120ms! */
            if (m->mel_pend_len >= m->d_chunk + m->v_right) {
                int n_em = m->mel_pend_len - m->v_right;
                int got48 = mvc_run_vocos_chunk(m, n_em, out48 + total_emitted, out_cap - total_emitted);
                total_emitted += got48;
                /* Single batched memmove + memcpy for mel_hist (zero O(n_em) shift loop!) */
                int copy_n = (n_em > MVC_MEL_HIST_CAP) ? MVC_MEL_HIST_CAP : n_em;
                int src_off = n_em - copy_n;
                int keep_h = MVC_MEL_HIST_CAP - copy_n;
                if (keep_h > m->mel_hist_len) keep_h = m->mel_hist_len;
                int drop_h = m->mel_hist_len - keep_h;
                if (keep_h > 0 && drop_h > 0) {
                    memmove(m->mel_hist, m->mel_hist + drop_h, (size_t)keep_h * sizeof(m->mel_hist[0]));
                }
                memcpy(m->mel_hist + keep_h, m->mel_pend + src_off, (size_t)copy_n * sizeof(m->mel_hist[0]));
                m->mel_hist_len = keep_h + copy_n;
                memmove(m->mel_pend, m->mel_pend + n_em,
                        (size_t)(m->mel_pend_len - n_em) * sizeof(m->mel_pend[0]));
                m->mel_pend_len -= n_em;
            }
        }
        mvc_consume_st(api, s1);
        mvc_consume_st(api, s2);
        mvc_consume_st(api, s3);
    }
    mvc_consume_st(api, st);
    for (int q = 0; q < 4; q++) if (c_ins[q]) api->ReleaseValue(c_ins[q]);
    for (int q = 0; q < 3; q++) if (c_outs[q]) api->ReleaseValue(c_outs[q]);

    double elapsed = mvc_now_ms() - t0;
    if (elapsed < 0.0) elapsed = 0.0;
    if (elapsed > 9999.0) elapsed = 9999.0;
    __atomic_store_n(&m->last_ms_x10, (int)llround(elapsed * 10.0), __ATOMIC_RELEASE);
    pthread_mutex_unlock(&m->state_lock);
    return total_emitted;
}

static void *mvc_worker_loop(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    MeanVc2Engine *m = (MeanVc2Engine *)arg;
    float local_in[MVC_MAX_STEP16];
    float local_out[MVC_MAX_OUT48];
    uint32_t last_seq = 0u;
    while (!__atomic_load_n(&m->work_stop, __ATOMIC_ACQUIRE)) {
        uint32_t jseq = __atomic_load_n(&m->job_seq, __ATOMIC_ACQUIRE);
        if (jseq != last_seq) {
            last_seq = jseq;
            int n16 = m->job_n16;
            uint32_t my_gen = m->job_gen;
            MeanVcCtl ctl = m->job_ctl;
            if (n16 > MVC_MAX_STEP16) n16 = MVC_MAX_STEP16;
            if (n16 < 0) n16 = 0;
            memcpy(local_in, m->job_in16, (size_t)n16 * sizeof(float));
            __atomic_store_n(&m->job_consumed_seq, jseq, __ATOMIC_RELEASE);
            if (my_gen != __atomic_load_n(&m->reset_gen, __ATOMIC_ACQUIRE)) continue;
            if (my_gen != m->worker_gen) {
                pthread_mutex_lock(&m->state_lock);
                mvc_reset_worker_caches(m);
                pthread_mutex_unlock(&m->state_lock);
                m->worker_gen = my_gen;
            }
            int n48 = mvc_infer_step(m, local_in, n16, &ctl, local_out, MVC_MAX_OUT48);
            if (n48 > 0 && my_gen == __atomic_load_n(&m->reset_gen, __ATOMIC_ACQUIRE) &&
                !__atomic_load_n(&m->work_stop, __ATOMIC_ACQUIRE)) {
                uint32_t dw = __atomic_load_n(&m->done_w, __ATOMIC_RELAXED);
                uint32_t dr = __atomic_load_n(&m->done_r, __ATOMIC_ACQUIRE);
                if ((uint32_t)(dw - dr) < 2u) {
                    int slot = (int)(dw & 1u);
                    memcpy(m->done_out48[slot], local_out, (size_t)n48 * sizeof(float));
                    m->done_n48[slot] = n48;
                    m->done_gen[slot] = my_gen;
                    __atomic_store_n(&m->done_w, dw + 1u, __ATOMIC_RELEASE);
                }
            }
            continue;
        }
        n3k0_wake_wait_ms(&m->work_wake, 200);
    }
    return NULL;
}

static void *mvc_ctrl_loop(void *arg) {
    MeanVc2Engine *m = (MeanVc2Engine *)arg;
    for (;;) {
        pthread_mutex_lock(&m->ctrl_lock);
        while (m->ctrl_cmd == 0 && !m->ctrl_stop) pthread_cond_wait(&m->ctrl_cv, &m->ctrl_lock);
        if (m->ctrl_stop) {
            pthread_mutex_unlock(&m->ctrl_lock);
            break;
        }
        int cmd = m->ctrl_cmd;
        char dir[1024] = {0}, r1[1024] = {0}, r2[1024] = {0};
        int preset = m->req_preset;
        int ep = m->req_ep;
        if (cmd == 1) {
            snprintf(dir, sizeof(dir), "%s", m->req_dir);
            snprintf(r1, sizeof(r1), "%s", m->req_ref1);
            snprintf(r2, sizeof(r2), "%s", m->req_ref2);
        }
        uint32_t gen = __atomic_load_n(&m->ctrl_gen, __ATOMIC_ACQUIRE);
        m->ctrl_cmd = 0;
        pthread_mutex_unlock(&m->ctrl_lock);

        if (cmd == 1) {
            mvc_load_sync_impl(m, dir, r1, r2, preset, ep, 1, gen);
            pthread_mutex_lock(&m->ctrl_lock);
            if (m->ctrl_cmd == 0) __atomic_store_n(&m->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&m->ctrl_lock);
        } else if (cmd == 2) {
            pthread_mutex_lock(&m->state_lock);
            mvc_release_sessions(m);
            __atomic_store_n(&m->failed, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&m->state_lock);
            pthread_mutex_lock(&m->ctrl_lock);
            if (m->ctrl_cmd == 0) __atomic_store_n(&m->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&m->ctrl_lock);
        }
    }
    return NULL;
}

static void mvc_init(MeanVc2Engine *m, int use_async) {
    memset(m, 0, sizeof(*m));
    n3k0_wake_reset(&m->work_wake);
    mvc_init_dsp_tables(m);
    pthread_mutex_init(&m->state_lock, NULL);
    pthread_mutex_init(&m->ctrl_lock, NULL);
    pthread_cond_init(&m->ctrl_cv, NULL);
    m->use_async = use_async;
    m->rt_preset = 0;
    m->rt_c_window = 19;
    m->rt_c_stride = 16;
    m->rng = 0x13579BDFu;
    m->underrun_env = 1.0;
}

static void mvc_ensure_workers(MeanVc2Engine *m) {
    pthread_mutex_lock(&m->ctrl_lock);
    if (m->use_async) {
        if (!__atomic_load_n(&m->work_started, __ATOMIC_ACQUIRE)) {
            if (n3k0_wake_init(&m->work_wake) == 0) {
                __atomic_store_n(&m->work_stop, 0, __ATOMIC_RELEASE);
                if (pthread_create(&m->work_th, NULL, mvc_worker_loop, m) == 0)
                    __atomic_store_n(&m->work_started, 1, __ATOMIC_RELEASE);
            }
        }
        if (!__atomic_load_n(&m->ctrl_started, __ATOMIC_ACQUIRE)) {
            m->ctrl_stop = 0;
            if (pthread_create(&m->ctrl_th, NULL, mvc_ctrl_loop, m) == 0)
                __atomic_store_n(&m->ctrl_started, 1, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&m->ctrl_lock);
}

static int mvc_load_sync(MeanVc2Engine *m, const char *dir, const char *ref1, const char *ref2,
                         int preset, int ep_pref) {
    mvc_ensure_workers(m);
    return mvc_load_sync_impl(m, dir, ref1, ref2, preset, ep_pref, 0, 0u);
}

static void mvc_request_load_async(MeanVc2Engine *m, const char *dir, const char *ref1, const char *ref2,
                                   int preset, int ep_pref) {
    __atomic_store_n(&m->ready, 0, __ATOMIC_RELEASE);
    mvc_ensure_workers(m);
    if (!__atomic_load_n(&m->ctrl_started, __ATOMIC_ACQUIRE) ||
        (m->use_async && !__atomic_load_n(&m->work_started, __ATOMIC_ACQUIRE))) {
        if (!m->use_async) mvc_load_sync(m, dir, ref1, ref2, preset, ep_pref);
        else {
            __atomic_store_n(&m->loading, 0, __ATOMIC_RELEASE);
            __atomic_store_n(&m->failed, 1, __ATOMIC_RELEASE);
        }
        return;
    }
    __atomic_add_fetch(&m->reset_gen, 1u, __ATOMIC_ACQ_REL);
    pthread_mutex_lock(&m->ctrl_lock);
    snprintf(m->req_dir, sizeof(m->req_dir), "%s", dir ? dir : "");
    snprintf(m->req_ref1, sizeof(m->req_ref1), "%s", ref1 ? ref1 : "");
    snprintf(m->req_ref2, sizeof(m->req_ref2), "%s", ref2 ? ref2 : "");
    m->req_preset = preset ? 1 : 0;
    m->req_ep = ep_pref;
    __atomic_add_fetch(&m->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&m->failed, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&m->loading, 1, __ATOMIC_RELEASE);
    m->ctrl_cmd = 1;
    pthread_cond_signal(&m->ctrl_cv);
    pthread_mutex_unlock(&m->ctrl_lock);
}

static void mvc_unload_async(MeanVc2Engine *m) {
    __atomic_store_n(&m->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&m->reset_gen, 1u, __ATOMIC_ACQ_REL);
    pthread_mutex_lock(&m->ctrl_lock);
    __atomic_add_fetch(&m->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    if (!__atomic_load_n(&m->ctrl_started, __ATOMIC_ACQUIRE)) {
        m->ctrl_cmd = 0;
        pthread_mutex_unlock(&m->ctrl_lock);
        pthread_mutex_lock(&m->state_lock);
        mvc_release_sessions(m);
        pthread_mutex_unlock(&m->state_lock);
        return;
    }
    m->ctrl_cmd = 2;
    pthread_cond_signal(&m->ctrl_cv);
    pthread_mutex_unlock(&m->ctrl_lock);
}

static void mvc_reset_stream(MeanVc2Engine *m) {
    memset(m->aa_hist, 0, sizeof(m->aa_hist));
    m->aa_pos = 0;
    m->dec_phase = 0;
    memset(m->in16_ring, 0, sizeof(m->in16_ring));
    m->in16_fill = 0;
    m->in16_primed = 0;
    m->out_rpos = 0;
    m->out_count = 0;
    m->jobs_submitted = 0;
    m->primed = 0;
    m->prime_started = 0;
    m->prime_wait48 = 0;
    m->underrun_env = 1.0;
    m->last_mv = 0.0f;
    if (m->use_async) {
        __atomic_add_fetch(&m->reset_gen, 1u, __ATOMIC_ACQ_REL);
    } else {
        mvc_reset_worker_caches(m);
    }
}

static void mvc_free(MeanVc2Engine *m) {
    pthread_mutex_lock(&m->ctrl_lock);
    int cprev = __atomic_load_n(&m->ctrl_started, __ATOMIC_ACQUIRE);
    pthread_t cth = m->ctrl_th;
    m->ctrl_stop = 1;
    __atomic_store_n(&m->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&m->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&m->ctrl_started, 0, __ATOMIC_RELEASE);
    pthread_cond_signal(&m->ctrl_cv);
    pthread_mutex_unlock(&m->ctrl_lock);
    if (cprev) pthread_join(cth, NULL);

    if (__atomic_load_n(&m->work_started, __ATOMIC_ACQUIRE)) {
        __atomic_store_n(&m->work_stop, 1, __ATOMIC_RELEASE);
        n3k0_wake_signal(&m->work_wake);
        pthread_join(m->work_th, NULL);
        __atomic_store_n(&m->work_started, 0, __ATOMIC_RELEASE);
    }
    n3k0_wake_close(&m->work_wake);

    pthread_mutex_lock(&m->state_lock);
    mvc_release_sessions(m);
    if (m->ort_held) {
        n3k0_ort_release();
        m->ort_held = 0;
    }
    m->lib = NULL; m->api = NULL; m->env = NULL; m->mem = NULL;
    pthread_mutex_unlock(&m->state_lock);
    pthread_cond_destroy(&m->ctrl_cv);
    pthread_mutex_destroy(&m->ctrl_lock);
    pthread_mutex_destroy(&m->state_lock);
}

/* Process one mono 48 kHz block (n == 256). Wait-free on audio thread! */
static int mvc_process(MeanVc2Engine *m, const float *in48, float *out48, float *mix_out, int n,
                       const MeanVcCtl *ctl) {
    int ready = __atomic_load_n(&m->ready, __ATOMIC_ACQUIRE);
    int hotswap_pending = 0;
    if (ready) {
        uint32_t lg = __atomic_load_n(&m->load_gen, __ATOMIC_ACQUIRE);
        if (lg != m->seen_load_gen) {
            if (m->mix <= 1e-6) {
                /* Read single atomic loaded_preset_pub so rapid live preset reloads can NEVER tear
                 * rt_c_window vs rt_c_stride into a negative keep16 memmove! */
                int pr = __atomic_load_n(&m->loaded_preset_pub, __ATOMIC_ACQUIRE);
                m->rt_preset = pr ? 1 : 0;
                m->rt_c_window = pr ? 11 : 19;
                m->rt_c_stride = pr ? 8  : 16;
                m->seen_load_gen = lg;
                __atomic_store_n(&m->latency_samples, mvc_calc_latency_samples(m, m->rt_preset), __ATOMIC_RELEASE);
                mvc_reset_stream(m);
            } else {
                hotswap_pending = 1;
            }
        }
    }
    int active = (ctl->enable && ready);
    if (!active && m->mix <= 1e-6) {
        if (m->mix != 0.0 || m->primed || m->prime_started || m->prime_wait48 > 0 ||
            m->out_count > 0 || m->in16_fill > 0) {
            m->mix = 0.0;
            mvc_reset_stream(m);
        }
        return 0;
    }

    if (m->use_async && __atomic_load_n(&m->work_started, __ATOMIC_ACQUIRE)) {
        uint32_t cur_gen = __atomic_load_n(&m->reset_gen, __ATOMIC_ACQUIRE);
        uint32_t dr = __atomic_load_n(&m->done_r, __ATOMIC_RELAXED);
        uint32_t dw = __atomic_load_n(&m->done_w, __ATOMIC_ACQUIRE);
        while (dr != dw) {
            int slot = (int)(dr & 1u);
            if (m->done_gen[slot] == cur_gen) {
                int dn = m->done_n48[slot];
                for (int s = 0; s < dn && m->out_count < MVC_OUT_CAP; s++) {
                    m->out_ring[(m->out_rpos + m->out_count) & MVC_OUT_MASK] = m->done_out48[slot][s];
                    m->out_count++;
                }
                if (dn > 0 && m->prime_wait48 <= 0) m->primed = 1;
            }
            dr++;
            __atomic_store_n(&m->done_r, dr, __ATOMIC_RELEASE);
        }
    }

    const int win16 = (m->rt_c_window - 1) * MVC_FB_HOP + MVC_FB_LEN; /* 3280 (120ms) or 2000 (40ms) */
    const int stride16 = m->rt_c_stride * MVC_FB_HOP;                 /* 2560 (120ms) or 1280 (40ms) */
    const int keep16 = win16 - stride16;                              /* 720 samples overlap */
    const int target_wait48 = mvc_prime_wait48(m, m->rt_preset);

    for (int i = 0; i < n; i++) {
        float x = isfinite(in48[i]) ? in48[i] : 0.0f;
        m->aa_hist[m->aa_pos] = x;
        if (++m->dec_phase >= 3) {
            m->dec_phase = 0;
            float acc = 0.0f;
            int idx = m->aa_pos;
            for (int k = 0; k < N3K0_AA_FIR_LEN; k++) {
                acc += N3K0_AA_TAPS_31[k] * m->aa_hist[idx];
                if (--idx < 0) idx = N3K0_AA_FIR_LEN - 1;
            }
            m->in16_ring[m->in16_fill++] = acc;
            if (m->in16_fill >= win16) {
                if (m->use_async) {
                    if (__atomic_load_n(&m->work_started, __ATOMIC_ACQUIRE)) {
                        uint32_t jseq = __atomic_load_n(&m->job_seq, __ATOMIC_RELAXED);
                        uint32_t cseq = __atomic_load_n(&m->job_consumed_seq, __ATOMIC_ACQUIRE);
                        if (jseq == cseq && !hotswap_pending) {
                            memcpy(m->job_in16, m->in16_ring, (size_t)win16 * sizeof(float));
                            m->job_n16 = win16;
                            m->job_gen = __atomic_load_n(&m->reset_gen, __ATOMIC_ACQUIRE);
                            m->job_ctl = *ctl;
                            uint32_t nseq = jseq + 1u;
                            if (nseq == 0u) nseq = 1u;
                            m->jobs_submitted++;
                            if (m->jobs_submitted >= 2 && !m->prime_started) {
                                /* Step 2 is the first audio-emitting step: start prime countdown AT submission,
                                 * matching mvc_calc_latency_samples to the exact sample & saving +T_infer! */
                                m->prime_started = 1;
                                m->prime_wait48 = target_wait48;
                            }
                            __atomic_store_n(&m->job_seq, nseq, __ATOMIC_RELEASE);
                            n3k0_wake_signal(&m->work_wake);
                        }
                    }
                } else if (!hotswap_pending) {
                    m->jobs_submitted++;
                    int n48 = mvc_infer_step(m, m->in16_ring, win16, ctl, m->sync_out48, MVC_MAX_OUT48);
                    for (int s = 0; s < n48 && m->out_count < MVC_OUT_CAP; s++) {
                        m->out_ring[(m->out_rpos + m->out_count) & MVC_OUT_MASK] = m->sync_out48[s];
                        m->out_count++;
                    }
                    if (n48 > 0 && !m->prime_started) {
                        m->prime_started = 1;
                        m->prime_wait48 = target_wait48;
                        if (m->prime_wait48 <= 0) m->primed = 1;
                    }
                }
                memmove(m->in16_ring, m->in16_ring + stride16, (size_t)keep16 * sizeof(float));
                m->in16_fill = keep16;
            }
        }
        if (++m->aa_pos >= N3K0_AA_FIR_LEN) m->aa_pos = 0;

        /* Cap excess buffer drift cleanly */
        unsigned max_q = (unsigned)(stride16 * 3 * 2 + 2048);
        if (m->out_count > max_q) {
            unsigned drop = m->out_count - (unsigned)(stride16 * 3);
            m->out_rpos = (m->out_rpos + drop) & MVC_OUT_MASK;
            m->out_count -= drop;
        }

        float mv = 0.0f;
        if (m->prime_wait48 > 0) {
            m->prime_wait48--;
            if (m->prime_wait48 == 0 && m->out_count > 0) m->primed = 1;
        } else if (m->out_count > 0) {
            if (!m->primed) m->primed = 1;
            mv = m->out_ring[m->out_rpos];
            m->out_rpos = (m->out_rpos + 1) & MVC_OUT_MASK;
            m->out_count--;
            m->last_mv = mv;
            if (m->underrun_env < 1.0) {
                m->underrun_env = fmin(1.0, m->underrun_env + 1.0 / 192.0);
                mv = (float)((double)mv * m->underrun_env);
            }
        } else if (m->primed && m->underrun_env > 0.0) {
            m->underrun_env = fmax(0.0, m->underrun_env - 1.0 / 192.0);
            mv = (float)((double)m->last_mv * m->underrun_env);
        }

        double tgt = (ctl->dsp_preroll_hold ||
                      (active && !hotswap_pending && (m->primed || (!m->use_async && m->mix > 0.5))))
                         ? 1.0
                         : 0.0;
        m->mix += 0.0025 * (tgt - m->mix);
        if (m->mix < 1e-6 && tgt == 0.0) m->mix = 0.0;
        if (m->mix > 1.0 - 1e-6 && tgt == 1.0) m->mix = 1.0;

        out48[i] = mv;
        mix_out[i] = (float)m->mix;
    }
    return 1;
}

#endif /* N3K0_MEANVC2_ENGINE_H */
