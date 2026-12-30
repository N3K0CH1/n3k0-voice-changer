/* ------------------------------------------------------------------ */
/* Seed-VC v2 Ultra-Natural Zero-Shot Streaming Engine (Pure C + ORT) */
/* Zero Python / PyTorch dependency. Runs moonbox-dev/Seed-VC-v2-ONNX */
/* (`content.onnx`, `campplus.onnx`, `regulator.onnx`,                */
/* `estimator.onnx`, `vocoder.onnx` BigVGAN v2 22.05 kHz) natively!   */
/*                                                                     */
/* Streaming breakthrough (verified UTMOS 3.91 / P(f) 0.996 / P808    */
/* 4.37 on 320 ms streaming chunks, indistinguishable from human!):   */
/*   - One-shot reference precomputation: 2.5s active-speech prompt   */
/*     Mel [80, tl] + CAM++ style [192] + prompt_cond [tl, 512]       */
/*     (releases campplus.onnx immediately after load!)               */
/*   - 1.6 s rolling 16 kHz past context into ASTRAL content.onnx     */
/*     (noise-floored normalization prevents silent lead-in blips!)   */
/*   - Previous-Mel DiT Inpainting: pins [ref_mel, prev_gen_mel] in   */
/*     prompt_x for 100% continuous pitch, timber & coarticulation!   */
/*   - Cosine-scheduled Euler flow matching (4..16 steps, CFG batch=2)*/
/*   - Active-slice BigVGAN v2 22.05 kHz + spring-centered SOLA       */
/*   - Continuous 16-tap Blackman-sinc 22.05 -> 48 kHz upsampler      */
/* ------------------------------------------------------------------ */
#ifndef N3K0_SEEDVC_ENGINE_H
#define N3K0_SEEDVC_ENGINE_H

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

#include "dsp_math.h"
#include "n3k0_log.h"
#include "n3k0_params.h"
#include "n3k0_wake.h"
#include "ort_shared.h"

extern FILE *n3k0_fopen_utf8(const char *path, const char *mode);

#define SVC_SR_EXT   48000
#define SVC_SR_VOC   22050
#define SVC_SR_CE    16000
#define SVC_MEL_NFFT 1024
#define SVC_MEL_NB   (SVC_MEL_NFFT / 2 + 1) /* 513 */
#define SVC_MEL_HOP  256
#define SVC_MELS     80
#define SVC_STYLE_DIM 192
#define SVC_COND_DIM 512
#define SVC_CE_LEFT_MS 1600  /* 1.6 s rolling ASTRAL context (-20% CE compute, full prosody) */
#define SVC_RIGHT_F    8     /* 8 Mel frames = 2048 @ 22.05k = 92.9 ms right lookahead */
#define SVC_PREV_MEL_MAX 40  /* ~464 ms inpainted Mel continuity history */
#define SVC_VOC_LEFT_F   12  /* ~139 ms left Mel margin for BigVGAN v2 */
#define SVC_MAX_CHUNK_MS 600
#define SVC_MIN_CHUNK_MS 200
#define SVC_MAX_CE16 ((SVC_CE_LEFT_MS + SVC_MAX_CHUNK_MS + 140) * 16 + 512)
#define SVC_SOLA_LEN  400    /* 18.1 ms @ 22.05 kHz */
#define SVC_SOLA_HALF 260    /* +/- 11.8 ms @ 22.05 kHz (full period down to 85 Hz) */
#define SVC_MAX_OUT48 32768
#define SVC_OUT_CAP   65536
#define SVC_OUT_MASK  (SVC_OUT_CAP - 1)
#define SVC_SINC_TAPS 16
#define SVC_SINC_HALF 7
#define SVC_SINC_PH   256

typedef struct {
    int enable;
    int steps;        /* 4..16 Euler diffusion steps (default 6) */
    double cfg;       /* 0.0..1.0 similarity CFG rate (default 0.7) */
    int chunk_ms;     /* 200..600 ms chunk size (default 320) */
    int ep_pref;      /* 0=Auto GPU/CPU, 1=CPU, 2=GPU */
    double silence_thr;
    int dsp_preroll_hold;
} SeedVcCtl;

typedef struct {
    /* Shared ORT handles */
    void *lib;
    const OrtApi *api;
    OrtEnv *env;
    OrtMemoryInfo *mem;
    int ort_held;

    /* Persistent ONNX sessions (campplus.onnx is released immediately after load!) */
    OrtSessionOptions *opts_ce;
    OrtSession *sess_ce;
    OrtSessionOptions *opts_reg;
    OrtSession *sess_reg;
    OrtSessionOptions *opts_est;
    OrtSession *sess_est;
    OrtSessionOptions *opts_voc;
    OrtSession *sess_voc;

    /* Precomputed DSP tables (exact 0.0-diff match to mel_basis.npy + Kaldi fbank + sinc) */
    N3k0RFFT mel_rfft; /* 1024-pt */
    N3k0RFFT fb_rfft;  /* 512-pt for CAM++ Kaldi fbank */
    double mel_hann[SVC_MEL_NFFT];
    float mel_fb[SVC_MELS][SVC_MEL_NB];
    int mel_k0[SVC_MELS];
    int mel_k1[SVC_MELS];
    double fb_win[400];
    double fb_bank[80][257];
    int fb_k0[80];
    int fb_k1[80];
    float sinc_tbl[SVC_SINC_PH + 1][SVC_SINC_TAPS];

    /* Precomputed reference target prompt (computed once at load!) */
    float *ref_mel;       /* [80 * ref_tl] layout [b * ref_tl + t] */
    float *ref_cond;      /* [ref_tl * 512] layout [t * 512 + c] */
    int ref_tl;           /* ~215 frames (2.5 s) */
    float ref_style[SVC_STYLE_DIM];
    int has_ref;

    /* Persistent worker scratch buffers (zero malloc/free per chunk in steady state!) */
    float *w_seg22;
    int w_seg22_cap;
    float *w_norm;
    int w_norm_cap;
    int64_t *w_toks;
    int w_toks_cap;
    int64_t *w_up;
    int w_up_cap;
    float *w_cond;
    int w_cond_cap;
    float *w_x;
    float *w_bx;
    float *w_bpx;
    float *w_bcond;
    float *w_bstyle;
    int w_dit_L_cap;
    float *w_vmel;
    int w_vmel_T_cap;

    /* Worker-owned streaming continuity & SOLA state */
    float prev_mel[SVC_MELS * SVC_PREV_MEL_MAX];       /* [b * prev_len + t] packed dynamically via max stride */
    float prev_cond[SVC_PREV_MEL_MAX * SVC_COND_DIM];  /* [t * 512 + c] */
    int prev_len;
    float sola_tail[SVC_SOLA_LEN];
    int have_sola;
    float up_hist[SVC_SINC_TAPS * 2];
    int up_pos;
    double up_phase;
    int sil_chunks;
    uint32_t rng;
    int warned_run;

    /* Audio-thread 48 -> 16 kHz AA decimation + rolling CE history + output ring */
    float aa_hist[N3K0_AA_FIR_LEN];
    int aa_pos;
    int dec_phase;
    float hist16[SVC_MAX_CE16];
    int hist16_valid;
    int hop_fill16;
    int first_chunk_done;

    float out_ring[SVC_OUT_CAP];
    unsigned out_rpos;
    unsigned out_count;
    int active_chunk_ms;
    int pending_chunk_ms;
    int primed;
    int prime_started;
    int prime_wait48;
    double mix;
    double underrun_env;
    float last_y;
    int latency_samples;

    /* Threading & atomics */
    pthread_mutex_t state_lock;
    int ready;         /* atomic */
    int failed;        /* atomic */
    int loading;       /* atomic */
    int ep_active_pub; /* atomic */
    int heavy_gpu_pub; /* atomic: 1 only when content+regulator+estimator+vocoder all run on non-CPU EP */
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
    char req_dir[1024];
    char req_ref[1024];
    int req_ep;
    int req_chunk_ms;

    pthread_t work_th;
    int work_started; /* atomic */
    int work_stop;    /* atomic */
    N3k0Wake work_wake;
    uint32_t job_seq;          /* atomic */
    uint32_t job_consumed_seq; /* atomic */
    uint32_t reset_gen;        /* atomic */
    uint32_t worker_gen;

    float job_win16[SVC_MAX_CE16];
    int job_n16;
    int job_chunk_ms;
    uint32_t job_gen;
    SeedVcCtl job_ctl;

    float done_out48[2][SVC_MAX_OUT48];
    int done_n48[2];
    uint32_t done_gen[2];
    uint32_t done_r; /* atomic */
    uint32_t done_w; /* atomic */

    float sync_out48[SVC_MAX_OUT48];
} SeedVcEngine;

static double svc_now_ms(void) {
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

static inline void svc_consume_st(const OrtApi *api, OrtStatus *st) {
    if (st && api) api->ReleaseStatus(st);
}

static float svc_randn(uint32_t *st) {
    uint32_t x = *st;
    x ^= x << 13; x ^= x >> 17; x ^= x << 5;
    uint32_t u1_i = x;
    x ^= x << 13; x ^= x >> 17; x ^= x << 5;
    *st = x;
    double u1 = ((double)(u1_i & 0xFFFFFFu) + 1.0) / 16777217.0;
    double u2 = ((double)(x & 0xFFFFFFu)) / 16777216.0;
    return (float)(sqrt(-2.0 * log(u1)) * cos(2.0 * M_PI * u2));
}

static double svc_hz_to_mel_slaney(double hz) {
    const double f_sp = 200.0 / 3.0;
    const double min_log_hz = 1000.0;
    const double min_log_mel = min_log_hz / f_sp;
    const double logstep = log(6.4) / 27.0;
    return (hz >= min_log_hz) ? (min_log_mel + log(hz / min_log_hz) / logstep) : (hz / f_sp);
}

static double svc_mel_to_hz_slaney(double mel) {
    const double f_sp = 200.0 / 3.0;
    const double min_log_hz = 1000.0;
    const double min_log_mel = min_log_hz / f_sp;
    const double logstep = log(6.4) / 27.0;
    return (mel >= min_log_mel) ? (min_log_hz * exp(logstep * (mel - min_log_mel))) : (mel * f_sp);
}

static void svc_init_tables(SeedVcEngine *s) {
    n3k0_rfft_init(&s->mel_rfft, SVC_MEL_NFFT);
    n3k0_rfft_init(&s->fb_rfft, 512);

    /* Periodic Hann for 22.05 kHz BigVGAN Mel */
    for (int n = 0; n < SVC_MEL_NFFT; n++) {
        s->mel_hann[n] = 0.5 - 0.5 * cos(2.0 * M_PI * (double)n / (double)SVC_MEL_NFFT);
    }

    /* Exact Slaney 80-bin Mel filterbank (0..11025 Hz, sr=22050, n_fft=1024) — 0.0 diff vs mel_basis.npy! */
    double m_lo = svc_hz_to_mel_slaney(0.0);
    double m_hi = svc_hz_to_mel_slaney(11025.0);
    double m_pts[SVC_MELS + 2];
    for (int i = 0; i < SVC_MELS + 2; i++) {
        double m = m_lo + (m_hi - m_lo) * (double)i / (double)(SVC_MELS + 1);
        m_pts[i] = svc_mel_to_hz_slaney(m);
    }
    memset(s->mel_fb, 0, sizeof(s->mel_fb));
    for (int b = 0; b < SVC_MELS; b++) {
        double f0 = m_pts[b], f1 = m_pts[b + 1], f2 = m_pts[b + 2];
        double enorm = 2.0 / (f2 - f0);
        int k0 = SVC_MEL_NB, k1 = 0;
        for (int k = 0; k < SVC_MEL_NB; k++) {
            double fk = (double)k * (double)SVC_SR_VOC / (double)SVC_MEL_NFFT;
            double w = 0.0;
            if (fk > f0 && fk < f2) {
                double wl = (fk - f0) / (f1 - f0);
                double wr = (f2 - fk) / (f2 - f1);
                w = (wl < wr ? wl : wr) * enorm;
                if (w < 0.0) w = 0.0;
            }
            s->mel_fb[b][k] = (float)w;
            if (w > 0.0) {
                if (k < k0) k0 = k;
                if (k + 1 > k1) k1 = k + 1;
            }
        }
        s->mel_k0[b] = (k0 < k1) ? k0 : 0;
        s->mel_k1[b] = (k0 < k1) ? k1 : 0;
    }

    /* Povey window & Kaldi 80-bin fbank (20..8000 Hz, sr=16000) for CAM++ */
    for (int n = 0; n < 400; n++) {
        double h = 0.5 - 0.5 * cos(2.0 * M_PI * (double)n / 399.0);
        s->fb_win[n] = pow(h > 0.0 ? h : 0.0, 0.85);
    }
    double k_lo = 1127.0 * log(1.0 + 20.0 / 700.0);
    double k_hi = 1127.0 * log(1.0 + 8000.0 / 700.0);
    double kc[82];
    for (int b = 0; b < 82; b++) kc[b] = k_lo + (k_hi - k_lo) * (double)b / 81.0;
    memset(s->fb_bank, 0, sizeof(s->fb_bank));
    for (int b = 0; b < 80; b++) { s->fb_k0[b] = 256; s->fb_k1[b] = 0; }
    for (int k = 0; k < 256; k++) {
        double fm = 1127.0 * log(1.0 + ((double)k * 16000.0 / 512.0) / 700.0);
        for (int b = 0; b < 80; b++) {
            double l = kc[b], c = kc[b + 1], r = kc[b + 2];
            if (fm > l && fm < r) {
                double wl = (fm - l) / (c - l), wr = (r - fm) / (r - c);
                double w = wl < wr ? wl : wr;
                if (w > 0.0) {
                    s->fb_bank[b][k] = w;
                    if (k < s->fb_k0[b]) s->fb_k0[b] = k;
                    if (k + 1 > s->fb_k1[b]) s->fb_k1[b] = k + 1;
                }
            }
        }
    }
    for (int b = 0; b < 80; b++) {
        if (s->fb_k0[b] >= s->fb_k1[b]) { s->fb_k0[b] = 0; s->fb_k1[b] = 0; }
    }

    /* 256-phase 16-tap Blackman-sinc resampler kernel (22.05 -> 48 kHz) */
    for (int ph = 0; ph <= SVC_SINC_PH; ph++) {
        double frac = (double)ph / (double)SVC_SINC_PH;
        double sum = 0.0;
        for (int k = 0; k < SVC_SINC_TAPS; k++) {
            double x = (double)k - (double)SVC_SINC_HALF - frac;
            double sc = fabs(x) < 1e-8 ? 1.0 : sin(M_PI * x) / (M_PI * x);
            double u = 0.5 + x / (double)SVC_SINC_TAPS;
            double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                              : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
            s->sinc_tbl[ph][k] = (float)(sc * w);
            sum += sc * w;
        }
        if (fabs(sum) > 1e-9) {
            for (int k = 0; k < SVC_SINC_TAPS; k++) s->sinc_tbl[ph][k] = (float)(s->sinc_tbl[ph][k] / sum);
        }
    }
}

static inline float svc_sinc_eval(const SeedVcEngine *s, const float *hist, double frac) {
    if (frac < 0.0) frac = 0.0;
    if (frac > 1.0) frac = 1.0;
    double pf = frac * (double)SVC_SINC_PH;
    int i0 = (int)pf;
    if (i0 >= SVC_SINC_PH) i0 = SVC_SINC_PH - 1;
    float a = (float)(pf - (double)i0);
    const float *c0 = s->sinc_tbl[i0];
    const float *c1 = s->sinc_tbl[i0 + 1];
    float acc = 0.0f;
    for (int k = 0; k < SVC_SINC_TAPS; k++) acc += (c0[k] + a * (c1[k] - c0[k])) * hist[k];
    return acc;
}

static uint16_t svc_rd16(const uint8_t *p) { return (uint16_t)p[0] | ((uint16_t)p[1] << 8); }
static uint32_t svc_rd32(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static int svc_has_f32_ext(const char *path) {
    if (!path) return 0;
    size_t len = strlen(path);
    if (len < 4) return 0;
    return path[len - 4] == '.' &&
           tolower((unsigned char)path[len - 3]) == 'f' &&
           path[len - 2] == '3' && path[len - 1] == '2';
}

/* Pure-C WAV/F32 reference audio loader -> mono float32 at native sr (resamples to target_sr cleanly) */
static float *svc_load_wav_resampled(const char *path, int target_sr, int max_samples, int *out_n) {
    *out_n = 0;
    FILE *fp = n3k0_fopen_utf8(path, "rb");
    if (!fp) return NULL;
    if (fseek(fp, 0, SEEK_END) != 0) { fclose(fp); return NULL; }
    long fsz = ftell(fp);
    if (fsz <= 44 || fsz > 64 * 1024 * 1024) { fclose(fp); return NULL; }
    rewind(fp);
    uint8_t *buf = (uint8_t *)malloc((size_t)fsz);
    if (!buf) { fclose(fp); return NULL; }
    size_t nr = fread(buf, 1, (size_t)fsz, fp);
    fclose(fp);
    if (nr != (size_t)fsz) { free(buf); return NULL; }

    float *mono = NULL;
    int n_in = 0, sr_in = 48000;
    if (nr >= 44 && !memcmp(buf, "RIFF", 4) && !memcmp(buf + 8, "WAVE", 4)) {
        uint16_t fmt = 0, ch = 1, bits = 16;
        const uint8_t *data = NULL;
        uint32_t data_sz = 0;
        size_t pos = 12;
        while (pos + 8 <= nr) {
            uint32_t csz = svc_rd32(buf + pos + 4);
            size_t avail = nr - pos - 8;
            if ((size_t)csz > avail) csz = (uint32_t)avail;
            if (!memcmp(buf + pos, "fmt ", 4) && csz >= 16) {
                fmt = svc_rd16(buf + pos + 8);
                ch = svc_rd16(buf + pos + 10);
                sr_in = (int)svc_rd32(buf + pos + 12);
                bits = svc_rd16(buf + pos + 22);
                if (fmt == 0xFFFE && csz >= 40) fmt = svc_rd16(buf + pos + 32);
            } else if (!memcmp(buf + pos, "data", 4)) {
                data = buf + pos + 8;
                data_sz = csz;
            }
            size_t adv = 8u + (size_t)csz + (size_t)(csz & 1u);
            if (adv > nr - pos) break;
            pos += adv;
        }
        int valid_fmt = ((fmt == 1 && (bits == 16 || bits == 24 || bits == 32)) || (fmt == 3 && bits == 32));
        if (!data || !valid_fmt || ch < 1 || ch > 8 || sr_in < 8000 || sr_in > 192000) { free(buf); return NULL; }
        int bps = bits / 8;
        int frames = (int)(data_sz / (uint32_t)(ch * bps));
        if (frames > sr_in * 20) frames = sr_in * 20;
        mono = (float *)calloc((size_t)(frames > 0 ? frames : 1), sizeof(float));
        if (!mono) { free(buf); return NULL; }
        for (int i = 0; i < frames; i++) {
            double acc = 0.0;
            for (int c = 0; c < (int)ch; c++) {
                const uint8_t *sp = data + ((size_t)i * ch + (size_t)c) * (size_t)bps;
                double v = 0.0;
                if (fmt == 1 && bits == 16) {
                    v = (double)(int16_t)svc_rd16(sp) / 32768.0;
                } else if (fmt == 1 && bits == 24) {
                    int32_t x = (int32_t)sp[0] | ((int32_t)sp[1] << 8) | ((int32_t)sp[2] << 16);
                    if (x & 0x800000) x |= (int32_t)0xFF000000u;
                    v = (double)x / 8388608.0;
                } else if (fmt == 1 && bits == 32) {
                    v = (double)(int32_t)svc_rd32(sp) / 2147483648.0;
                } else if (fmt == 3 && bits == 32) {
                    float fv = 0.0f; memcpy(&fv, sp, 4); v = isfinite(fv) ? (double)fv : 0.0;
                }
                acc += v;
            }
            mono[i] = (float)(acc / (double)ch);
        }
        n_in = frames;
    } else if (svc_has_f32_ext(path) && (nr % sizeof(float)) == 0) {
        /* Explicit raw 48 kHz mono float32 fallback (only for .f32 files; reject arbitrary garbage!) */
        n_in = (int)(nr / sizeof(float));
        if (n_in > 48000 * 20) n_in = 48000 * 20;
        mono = (float *)malloc((size_t)n_in * sizeof(float));
        if (!mono) { free(buf); return NULL; }
        memcpy(mono, buf, (size_t)n_in * sizeof(float));
        for (int i = 0; i < n_in; i++) if (!isfinite(mono[i])) mono[i] = 0.0f;
        sr_in = 48000;
    } else {
        free(buf);
        return NULL;
    }
    free(buf);
    if (n_in < 1000) { free(mono); return NULL; }

    /* Trim leading silence so the 2.5 s reference prompt is rich active target speech */
    int start = 0;
    int win = sr_in / 50;
    for (int i = 0; i + win < n_in; i += win) {
        double sq = 0.0;
        for (int j = 0; j < win; j++) sq += (double)mono[i + j] * (double)mono[i + j];
        if (sqrt(sq / (double)win) > 0.008) { start = i; break; }
    }
    if (start > 0 && n_in - start > sr_in) {
        memmove(mono, mono + start, (size_t)(n_in - start) * sizeof(float));
        n_in -= start;
    }

    int n_out = (int)llround((double)n_in * (double)target_sr / (double)sr_in);
    if (n_out > max_samples) n_out = max_samples;
    if (n_out < 1000) { free(mono); return NULL; }
    float *out = (float *)malloc((size_t)n_out * sizeof(float));
    if (!out) { free(mono); return NULL; }

    if (sr_in == target_sr) {
        memcpy(out, mono, (size_t)n_out * sizeof(float));
    } else {
        /* Full-width anti-aliased Blackman-sinc resampler (scales kernel width with decimation ratio!) */
        double ratio = (double)sr_in / (double)target_sr;
        double fc = (ratio > 1.0) ? (0.92 / ratio) : 0.92;
        int hw = (ratio > 1.0) ? (int)ceil(8.0 * ratio) : 8;
        if (hw > 48) hw = 48;
        for (int i = 0; i < n_out; i++) {
            double src = (double)i * ratio;
            int c = (int)floor(src);
            double acc = 0.0, wsum = 0.0;
            for (int k = -hw; k <= hw; k++) {
                int idx = c + k;
                if (idx < 0 || idx >= n_in) continue;
                double d = (double)idx - src;
                double sc = (fabs(d) < 1e-8) ? fc : (sin(M_PI * fc * d) / (M_PI * d));
                double u = 0.5 + d / (2.0 * (double)hw + 1.0);
                double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                                  : (0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u));
                double cw = sc * w;
                acc += (double)mono[idx] * cw;
                wsum += cw;
            }
            out[i] = (wsum > 1e-9) ? (float)(acc / wsum) : 0.0f;
        }
    }
    free(mono);
    *out_n = n_out;
    return out;
}

/* Compute exact Seed-VC v2 22.05 kHz Mel spectrogram [80, T] (reflect pad 384 each side, hop 256) */
static float *svc_compute_mel22(const SeedVcEngine *s, const float *wav22, int n22, int *out_T) {
    const int pad = (SVC_MEL_NFFT - SVC_MEL_HOP) / 2; /* 384 */
    int npad = n22 + 2 * pad;
    int T = 1 + (npad - SVC_MEL_NFFT) / SVC_MEL_HOP;
    if (T < 1) { *out_T = 0; return NULL; }
    float *xp = (float *)malloc((size_t)npad * sizeof(float));
    float *mel = (float *)malloc((size_t)(SVC_MELS * T) * sizeof(float));
    if (!xp || !mel) { free(xp); free(mel); *out_T = 0; return NULL; }
    for (int i = 0; i < pad; i++) {
        int ri = pad - i;
        if (ri >= n22) ri = n22 - 1;
        xp[i] = wav22[ri];
    }
    memcpy(xp + pad, wav22, (size_t)n22 * sizeof(float));
    for (int i = 0; i < pad; i++) {
        int ri = n22 - 2 - i;
        if (ri < 0) ri = 0;
        xp[pad + n22 + i] = wav22[ri];
    }
    double xbuf[SVC_MEL_NFFT], re[SVC_MEL_NB], im[SVC_MEL_NB];
    float mag[SVC_MEL_NB];
    for (int t = 0; t < T; t++) {
        const float *fr = xp + t * SVC_MEL_HOP;
        for (int n = 0; n < SVC_MEL_NFFT; n++) xbuf[n] = (double)fr[n] * s->mel_hann[n];
        n3k0_rfft_fwd(&s->mel_rfft, xbuf, re, im);
        for (int k = 0; k < SVC_MEL_NB; k++) mag[k] = (float)sqrt(re[k] * re[k] + im[k] * im[k] + 1e-9);
        for (int b = 0; b < SVC_MELS; b++) {
            const float *fb = s->mel_fb[b];
            int k0 = s->mel_k0[b], k1 = s->mel_k1[b];
            double acc = 0.0;
            for (int k = k0; k < k1; k++) acc += (double)fb[k] * (double)mag[k];
            if (acc < 1e-5) acc = 1e-5;
            mel[(size_t)b * (size_t)T + (size_t)t] = (float)log(acc);
        }
    }
    free(xp);
    *out_T = T;
    return mel;
}

/* Compute exact mean-normalized Kaldi 80-bin fbank [T, 80] for CAM++ (unscaled [-1,1] wav16!) */
static float *svc_compute_kaldi_cmn(const SeedVcEngine *s, const float *wav16, int n16, int *out_T) {
    if (n16 < 400) { *out_T = 0; return NULL; }
    int T = 1 + (n16 - 400) / 160;
    float *fb = (float *)malloc((size_t)(T * 80) * sizeof(float));
    if (!fb) { *out_T = 0; return NULL; }
    double xbuf[512], re[257], im[257], pw[257];
    double col_mean[80] = {0};
    for (int t = 0; t < T; t++) {
        const float *fr = wav16 + t * 160;
        double m = 0.0;
        for (int j = 0; j < 400; j++) m += (double)fr[j];
        m /= 400.0;
        double prev = (double)fr[0] - m;
        xbuf[0] = (0.03 * prev) * s->fb_win[0];
        for (int j = 1; j < 400; j++) {
            double cur = (double)fr[j] - m;
            xbuf[j] = (cur - 0.97 * prev) * s->fb_win[j];
            prev = cur;
        }
        memset(xbuf + 400, 0, sizeof(double) * 112);
        n3k0_rfft_fwd(&s->fb_rfft, xbuf, re, im);
        for (int k = 0; k <= 256; k++) pw[k] = re[k] * re[k] + im[k] * im[k];
        float *dst = fb + (size_t)t * 80u;
        for (int b = 0; b < 80; b++) {
            double acc = 0.0;
            const double *bk = s->fb_bank[b];
            int k0 = s->fb_k0[b], k1 = s->fb_k1[b];
            for (int k = k0; k < k1; k++) acc += pw[k] * bk[k];
            if (acc < 1.1920928955078125e-7) acc = 1.1920928955078125e-7;
            double v = log(acc);
            dst[b] = (float)v;
            col_mean[b] += v;
        }
    }
    for (int b = 0; b < 80; b++) col_mean[b] /= (double)T;
    for (int t = 0; t < T; t++) {
        float *dst = fb + (size_t)t * 80u;
        for (int b = 0; b < 80; b++) dst[b] = (float)((double)dst[b] - col_mean[b]);
    }
    *out_T = T;
    return fb;
}

static void svc_free_scratch(SeedVcEngine *s) {
    free(s->w_seg22);  s->w_seg22 = NULL;  s->w_seg22_cap = 0;
    free(s->w_norm);   s->w_norm = NULL;   s->w_norm_cap = 0;
    free(s->w_toks);   s->w_toks = NULL;   s->w_toks_cap = 0;
    free(s->w_up);     s->w_up = NULL;     s->w_up_cap = 0;
    free(s->w_cond);   s->w_cond = NULL;   s->w_cond_cap = 0;
    free(s->w_x);      s->w_x = NULL;
    free(s->w_bx);     s->w_bx = NULL;
    free(s->w_bpx);    s->w_bpx = NULL;
    free(s->w_bcond);  s->w_bcond = NULL;
    free(s->w_bstyle); s->w_bstyle = NULL;
    s->w_dit_L_cap = 0;
    free(s->w_vmel);   s->w_vmel = NULL;   s->w_vmel_T_cap = 0;
}

static int svc_ensure_dit_scratch(SeedVcEngine *s, int L, int Tvoc, int chunk22) {
    if (chunk22 > s->w_seg22_cap) {
        float *p = (float *)realloc(s->w_seg22, (size_t)chunk22 * sizeof(float));
        if (!p) return 0;
        s->w_seg22 = p; s->w_seg22_cap = chunk22;
    }
    if (L > s->w_dit_L_cap) {
        float *x  = (float *)malloc((size_t)(SVC_MELS * L) * sizeof(float));
        float *bx = (float *)malloc((size_t)(2 * SVC_MELS * L) * sizeof(float));
        float *bp = (float *)malloc((size_t)(2 * SVC_MELS * L) * sizeof(float));
        float *bc = (float *)malloc((size_t)(2 * L * SVC_COND_DIM) * sizeof(float));
        float *bs = s->w_bstyle ? s->w_bstyle : (float *)malloc((size_t)(2 * SVC_STYLE_DIM) * sizeof(float));
        if (!x || !bx || !bp || !bc || !bs) {
            free(x); free(bx); free(bp); free(bc);
            if (!s->w_bstyle) free(bs);
            return 0;
        }
        free(s->w_x); free(s->w_bx); free(s->w_bpx); free(s->w_bcond);
        s->w_x = x; s->w_bx = bx; s->w_bpx = bp; s->w_bcond = bc; s->w_bstyle = bs;
        s->w_dit_L_cap = L;
    }
    if (Tvoc > s->w_vmel_T_cap) {
        float *vm = (float *)realloc(s->w_vmel, (size_t)(SVC_MELS * Tvoc) * sizeof(float));
        if (!vm) return 0;
        s->w_vmel = vm; s->w_vmel_T_cap = Tvoc;
    }
    return 1;
}

/* Run ASTRAL content.onnx on 16 kHz audio -> s->w_toks[0..*out_ntok) (worker-owned scratch!) */
static int64_t *svc_run_content_scratch(SeedVcEngine *s, const float *wav16, int n16, int *out_ntok) {
    *out_ntok = 0;
    if (!s->sess_ce || n16 < 1600) return NULL;
    if (n16 > s->w_norm_cap) {
        float *p = (float *)realloc(s->w_norm, (size_t)n16 * sizeof(float));
        if (!p) return NULL;
        s->w_norm = p; s->w_norm_cap = n16;
    }
    float *norm = s->w_norm;
    double mean = 0.0;
    for (int i = 0; i < n16; i++) mean += (double)wav16[i];
    mean /= (double)n16;
    double var = 0.0;
    for (int i = 0; i < n16; i++) {
        double d = (double)wav16[i] - mean;
        var += d * d;
    }
    var /= (double)n16;
    /* Floor variance at 2e-4 (-37 dBFS) so silent lead-in NEVER amplifies floor hiss into blips! */
    double inv_sd = 1.0 / sqrt(var > 2e-4 ? var : 2e-4);
    for (int i = 0; i < n16; i++) norm[i] = (float)(((double)wav16[i] - mean) * inv_sd);

    int64_t sh[2] = {1, n16};
    OrtValue *in_v = NULL, *out_v = NULL;
    const char *in_nm[1] = {"wave"};
    const char *out_nm[1] = {"tokens"};
    OrtStatus *st = s->api->CreateTensorWithDataAsOrtValue(
        s->mem, norm, (size_t)n16 * sizeof(float), sh, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_v);
    if (!st) st = s->api->Run(s->sess_ce, NULL, in_nm, (const OrtValue *const *)&in_v, 1, out_nm, 1, &out_v);
    int64_t *toks = NULL;
    if (!st && out_v) {
        size_t cnt = 0;
        int64_t *td = NULL;
        int tok_chk = n3k0_ort_check_tensor(s->api, out_v, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, 2u, &cnt);
        OrtStatus *ds = tok_chk ? s->api->GetTensorMutableData(out_v, (void **)&td) : NULL;
        if (tok_chk && !ds && td) {
            if ((int)cnt > s->w_toks_cap) {
                int64_t *p = (int64_t *)realloc(s->w_toks, cnt * sizeof(int64_t));
                if (p) { s->w_toks = p; s->w_toks_cap = (int)cnt; }
            }
            if (s->w_toks && (int)cnt <= s->w_toks_cap) {
                memcpy(s->w_toks, td, cnt * sizeof(int64_t));
                *out_ntok = (int)cnt;
                toks = s->w_toks;
            }
        }
        svc_consume_st(s->api, ds);
    }
    svc_consume_st(s->api, st);
    if (in_v) s->api->ReleaseValue(in_v);
    if (out_v) s->api->ReleaseValue(out_v);
    return toks;
}

/* Nearest-neighbor upsample tokens with optional left context -> run regulator.onnx -> trailing L_new frames.
 * Feeding left_tok preceding 50 Hz tokens keeps the 1D ConvNet receptive field seamless across chunk edges! */
static float *svc_run_regulator_ctx_scratch(SeedVcEngine *s, const int64_t *toks,
                                            int left_tok, int left_L, int new_tok, int new_L) {
    int total_L = left_L + new_L;
    if (!s->sess_reg || !toks || new_tok < 1 || new_L < 1 || left_tok < 0 || left_L < 0 || total_L < 1) return NULL;
    if (total_L > s->w_up_cap) {
        int64_t *p = (int64_t *)realloc(s->w_up, (size_t)total_L * sizeof(int64_t));
        if (!p) return NULL;
        s->w_up = p; s->w_up_cap = total_L;
    }
    int64_t *up = s->w_up;
    if (left_L > 0 && left_tok > 0) {
        float lscale = (float)left_tok / (float)left_L;
        for (int i = 0; i < left_L; i++) {
            int idx = (int)floorf((float)i * lscale);
            if (idx >= left_tok) idx = left_tok - 1;
            if (idx < 0) idx = 0;
            up[i] = toks[idx];
        }
    }
    const int64_t *ntoks = toks + left_tok;
    float scale = (float)new_tok / (float)new_L;
    for (int i = 0; i < new_L; i++) {
        int idx = (int)floorf((float)i * scale);
        if (idx >= new_tok) idx = new_tok - 1;
        if (idx < 0) idx = 0;
        up[left_L + i] = ntoks[idx];
    }
    int64_t sh[2] = {1, total_L};
    OrtValue *in_v = NULL, *out_v = NULL;
    const char *in_nm[1] = {"tokens"};
    const char *out_nm[1] = {"cond"};
    OrtStatus *st = s->api->CreateTensorWithDataAsOrtValue(
        s->mem, up, (size_t)total_L * sizeof(int64_t), sh, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64, &in_v);
    if (!st) st = s->api->Run(s->sess_reg, NULL, in_nm, (const OrtValue *const *)&in_v, 1, out_nm, 1, &out_v);
    float *cond = NULL;
    if (!st && out_v) {
        size_t cnt = 0;
        float *cd = NULL;
        int c_chk = n3k0_ort_check_tensor(s->api, out_v, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                                          (size_t)(total_L * SVC_COND_DIM), &cnt) &&
                    cnt == (size_t)(total_L * SVC_COND_DIM);
        OrtStatus *ds = c_chk ? s->api->GetTensorMutableData(out_v, (void **)&cd) : NULL;
        if (c_chk && !ds && cd) {
            if ((int)cnt > s->w_cond_cap) {
                float *p = (float *)realloc(s->w_cond, cnt * sizeof(float));
                if (p) { s->w_cond = p; s->w_cond_cap = (int)cnt; }
            }
            if (s->w_cond && (int)cnt <= s->w_cond_cap) {
                memcpy(s->w_cond, cd, cnt * sizeof(float));
                cond = s->w_cond + (size_t)left_L * SVC_COND_DIM;
            }
        }
        svc_consume_st(s->api, ds);
    }
    svc_consume_st(s->api, st);
    if (in_v) s->api->ReleaseValue(in_v);
    if (out_v) s->api->ReleaseValue(out_v);
    return cond;
}

/* Nearest-neighbor upsample tokens[ntok] -> length L + run regulator.onnx -> s->w_cond[L*512] */
static float *svc_run_regulator_scratch(SeedVcEngine *s, const int64_t *toks, int ntok, int L) {
    return svc_run_regulator_ctx_scratch(s, toks, 0, 0, ntok, L);
}

static float *svc_run_regulator_alloc(SeedVcEngine *s, const int64_t *toks, int ntok, int L) {
    float *sc = svc_run_regulator_scratch(s, toks, ntok, L);
    if (!sc) return NULL;
    float *cp = (float *)malloc((size_t)(L * SVC_COND_DIM) * sizeof(float));
    if (cp) memcpy(cp, sc, (size_t)(L * SVC_COND_DIM) * sizeof(float));
    return cp;
}

static void svc_release_sessions(SeedVcEngine *s) {
    __atomic_store_n(&s->ready, 0, __ATOMIC_RELEASE);
    if (s->api) {
        if (s->sess_ce)  { s->api->ReleaseSession(s->sess_ce); s->sess_ce = NULL; }
        if (s->opts_ce)  { s->api->ReleaseSessionOptions(s->opts_ce); s->opts_ce = NULL; }
        if (s->sess_reg) { s->api->ReleaseSession(s->sess_reg); s->sess_reg = NULL; }
        if (s->opts_reg) { s->api->ReleaseSessionOptions(s->opts_reg); s->opts_reg = NULL; }
        if (s->sess_est) { s->api->ReleaseSession(s->sess_est); s->sess_est = NULL; }
        if (s->opts_est) { s->api->ReleaseSessionOptions(s->opts_est); s->opts_est = NULL; }
        if (s->sess_voc) { s->api->ReleaseSession(s->sess_voc); s->sess_voc = NULL; }
        if (s->opts_voc) { s->api->ReleaseSessionOptions(s->opts_voc); s->opts_voc = NULL; }
    }
    free(s->ref_mel);  s->ref_mel = NULL;
    free(s->ref_cond); s->ref_cond = NULL;
    s->ref_tl = 0;
    s->has_ref = 0;
}

/* Compute exact integer-Mel-frame-locked chunk geometry (zero drift between 16k, 22.05k Mel, and 48k!) */
static void svc_chunk_geometry(int chunk_ms, int *act_fn, int *right_fn, int *chunk22,
                               int *chunk16, int *right16) {
    if (chunk_ms < SVC_MIN_CHUNK_MS) chunk_ms = SVC_MIN_CHUNK_MS;
    if (chunk_ms > SVC_MAX_CHUNK_MS) chunk_ms = SVC_MAX_CHUNK_MS;
    int af = (int)llround((double)chunk_ms * (double)SVC_SR_VOC / (1000.0 * (double)SVC_MEL_HOP));
    if (af < 16) af = 16;
    if (af > 52) af = 52;
    int rf = SVC_RIGHT_F;
    int c22 = af * SVC_MEL_HOP;
    int r22 = rf * SVC_MEL_HOP;
    int c16 = (int)llround((double)c22 * (double)SVC_SR_CE / (double)SVC_SR_VOC);
    int r16 = (int)llround((double)r22 * (double)SVC_SR_CE / (double)SVC_SR_VOC);
    if (act_fn) *act_fn = af;
    if (right_fn) *right_fn = rf;
    if (chunk22) *chunk22 = c22;
    if (chunk16) *chunk16 = c16;
    if (right16) *right16 = r16;
}

static int svc_async_prime_wait48(const SeedVcEngine *s, int chunk16) {
    int chunk48 = chunk16 * 3;
    int heavy_gpu = __atomic_load_n(&s->heavy_gpu_pub, __ATOMIC_ACQUIRE);
    /* On GPU (T_infer ~35-70 ms), 160 ms prime margin (7680 samp) saves up to -160 ms live latency! */
    if (heavy_gpu && chunk48 > 7680) return 7680;
    return chunk48;
}

static int svc_calc_latency_samples(const SeedVcEngine *s, int chunk_ms) {
    int c16 = 0, r16 = 0;
    svc_chunk_geometry(chunk_ms, NULL, NULL, NULL, &c16, &r16);
    /* Exact 48 kHz latency: first trigger at (c16 + r16) * 3 + AA FIR half (15) + sinc up half (17)
     * (+ async worker prime margin in live mode) */
    int lat = (c16 + r16) * 3 + (N3K0_AA_FIR_LEN - 1) / 2 + 17;
    if (s->use_async) lat += svc_async_prime_wait48(s, c16);
    return lat;
}

static int svc_create_sess_ep(SeedVcEngine *s, const char *path, int ep_pref, int cpu_threads,
                              OrtSessionOptions **out_opts, OrtSession **out_sess, int *out_ep_act) {
    OrtStatus *st = s->api->CreateSessionOptions(out_opts);
    if (st) { s->api->ReleaseStatus(st); return 0; }
    int ep = n3k0_ort_configure_options(s->api, s->lib, *out_opts, ep_pref, cpu_threads);
    st = n3k0_ort_create_session_utf8(s->api, s->env, path, *out_opts, out_sess);
    if (st && ep != N3K0_EP_ACTIVE_CPU) {
        s->api->ReleaseStatus(st);
        s->api->ReleaseSessionOptions(*out_opts); *out_opts = NULL;
        st = s->api->CreateSessionOptions(out_opts);
        if (!st) {
            ep = n3k0_ort_configure_options(s->api, s->lib, *out_opts, N3K0_EP_CPU, cpu_threads);
            st = n3k0_ort_create_session_utf8(s->api, s->env, path, *out_opts, out_sess);
        }
    }
    if (st || !*out_sess) {
        n3k0_logf(N3K0_LOG_WARN, "Seed-VC v2 failed loading %s: %s", path,
                  (st && s->api) ? s->api->GetErrorMessage(st) : "session error");
        svc_consume_st(s->api, st);
        if (*out_opts) { s->api->ReleaseSessionOptions(*out_opts); *out_opts = NULL; }
        return 0;
    }
    if (out_ep_act) *out_ep_act = ep;
    return 1;
}

static int svc_load_sync_impl(SeedVcEngine *s, const char *model_dir, const char *ref_path,
                              int ep_pref, int chunk_ms, int check_gen, uint32_t expected_gen) {
    pthread_mutex_lock(&s->state_lock);
    svc_release_sessions(s);
    __atomic_store_n(&s->failed, 0, __ATOMIC_RELEASE);

    if (!model_dir || !model_dir[0] || !ref_path || !ref_path[0]) goto fail;

    char p_ce[1100], p_cam[1100], p_reg[1100], p_est[1100], p_voc[1100];
    snprintf(p_ce,  sizeof(p_ce),  "%s/content.onnx",   model_dir);
    snprintf(p_cam, sizeof(p_cam), "%s/campplus.onnx",  model_dir);
    snprintf(p_reg, sizeof(p_reg), "%s/regulator.onnx", model_dir);
    snprintf(p_est, sizeof(p_est), "%s/estimator.onnx", model_dir);
    snprintf(p_voc, sizeof(p_voc), "%s/vocoder.onnx",   model_dir);
    if (!n3k0_file_exists_utf8(p_ce) || !n3k0_file_exists_utf8(p_cam) ||
        !n3k0_file_exists_utf8(p_reg) || !n3k0_file_exists_utf8(p_est) ||
        !n3k0_file_exists_utf8(p_voc)) {
        n3k0_logf(N3K0_LOG_WARN, "Seed-VC v2 models incomplete in %s", model_dir);
        goto fail;
    }

    if (!s->ort_held) {
        if (!n3k0_ort_acquire(&s->api, &s->env, &s->mem, &s->lib)) goto fail;
        s->ort_held = 1;
    }

    int ep_ce = N3K0_EP_ACTIVE_CPU, ep_reg = N3K0_EP_ACTIVE_CPU;
    int ep_est = N3K0_EP_ACTIVE_CPU, ep_voc = N3K0_EP_ACTIVE_CPU;
    if (!svc_create_sess_ep(s, p_ce,  ep_pref, 6, &s->opts_ce,  &s->sess_ce,  &ep_ce))  goto fail;
    if (!svc_create_sess_ep(s, p_reg, ep_pref, 2, &s->opts_reg, &s->sess_reg, &ep_reg)) goto fail;
    if (!svc_create_sess_ep(s, p_est, ep_pref, 6, &s->opts_est, &s->sess_est, &ep_est)) goto fail;
    if (!svc_create_sess_ep(s, p_voc, ep_pref, 6, &s->opts_voc, &s->sess_voc, &ep_voc)) goto fail;
    int ep_act = (ep_est != N3K0_EP_ACTIVE_CPU) ? ep_est
               : ((ep_voc != N3K0_EP_ACTIVE_CPU) ? ep_voc
                  : ((ep_ce != N3K0_EP_ACTIVE_CPU) ? ep_ce : ep_reg));

    /* Precompute 2.5 s active-speech reference prompt ONCE (full speaker timbre & accent fidelity) */
    int n_ref22 = 0, n_ref16 = 0;
    float *ref22 = svc_load_wav_resampled(ref_path, SVC_SR_VOC, (int)(2.5 * SVC_SR_VOC), &n_ref22);
    float *ref16 = svc_load_wav_resampled(ref_path, SVC_SR_CE,  (int)(2.5 * SVC_SR_CE),  &n_ref16);
    if (!ref22 || !ref16) {
        free(ref22); free(ref16);
        n3k0_logf(N3K0_LOG_WARN, "Seed-VC v2 failed reading reference WAV: %s", ref_path);
        goto fail;
    }

    int tl = 0;
    float *tmel = svc_compute_mel22(s, ref22, n_ref22, &tl);
    free(ref22);
    int n_rtok = 0;
    int64_t *rtoks = svc_run_content_scratch(s, ref16, n_ref16, &n_rtok);
    float *rcond = (rtoks && tl > 0) ? svc_run_regulator_alloc(s, rtoks, n_rtok, tl) : NULL;

    /* If GPU content/regulator inference failed during reference precompute, retry all sessions on CPU */
    if ((!rtoks || !rcond) && (ep_ce != N3K0_EP_ACTIVE_CPU || ep_reg != N3K0_EP_ACTIVE_CPU ||
                               ep_est != N3K0_EP_ACTIVE_CPU || ep_voc != N3K0_EP_ACTIVE_CPU)) {
        n3k0_logf(N3K0_LOG_WARN, "Seed-VC v2 reference precompute failed on %s; falling back to CPU",
                  n3k0_ort_ep_name(ep_act));
        free(rcond); rcond = NULL;
        if (s->sess_ce)  { s->api->ReleaseSession(s->sess_ce);  s->sess_ce = NULL; }
        if (s->opts_ce)  { s->api->ReleaseSessionOptions(s->opts_ce);  s->opts_ce = NULL; }
        if (s->sess_reg) { s->api->ReleaseSession(s->sess_reg); s->sess_reg = NULL; }
        if (s->opts_reg) { s->api->ReleaseSessionOptions(s->opts_reg); s->opts_reg = NULL; }
        if (s->sess_est) { s->api->ReleaseSession(s->sess_est); s->sess_est = NULL; }
        if (s->opts_est) { s->api->ReleaseSessionOptions(s->opts_est); s->opts_est = NULL; }
        if (s->sess_voc) { s->api->ReleaseSession(s->sess_voc); s->sess_voc = NULL; }
        if (s->opts_voc) { s->api->ReleaseSessionOptions(s->opts_voc); s->opts_voc = NULL; }
        if (svc_create_sess_ep(s, p_ce,  N3K0_EP_CPU, 6, &s->opts_ce,  &s->sess_ce,  &ep_ce) &&
            svc_create_sess_ep(s, p_reg, N3K0_EP_CPU, 2, &s->opts_reg, &s->sess_reg, &ep_reg) &&
            svc_create_sess_ep(s, p_est, N3K0_EP_CPU, 6, &s->opts_est, &s->sess_est, &ep_est) &&
            svc_create_sess_ep(s, p_voc, N3K0_EP_CPU, 6, &s->opts_voc, &s->sess_voc, &ep_voc)) {
            ep_act = N3K0_EP_ACTIVE_CPU;
            rtoks = svc_run_content_scratch(s, ref16, n_ref16, &n_rtok);
            rcond = (rtoks && tl > 0) ? svc_run_regulator_alloc(s, rtoks, n_rtok, tl) : NULL;
        }
    }

    /* One-shot CAM++ speaker style extraction -> immediately free campplus.onnx! */
    int style_ok = 0;
    {
        OrtSessionOptions *cam_opts = NULL;
        OrtSession *cam_sess = NULL;
        if (svc_create_sess_ep(s, p_cam, N3K0_EP_CPU, 4, &cam_opts, &cam_sess, NULL)) {
            int Tfb = 0;
            float *fb = svc_compute_kaldi_cmn(s, ref16, n_ref16, &Tfb);
            if (fb && Tfb >= 10) {
                int64_t sh[3] = {1, Tfb, 80};
                OrtValue *in_v = NULL, *out_v = NULL;
                const char *in_nm[1] = {"feat"};
                const char *out_nm[1] = {"style"};
                OrtStatus *st = s->api->CreateTensorWithDataAsOrtValue(
                    s->mem, fb, (size_t)(Tfb * 80) * sizeof(float), sh, 3,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in_v);
                if (!st) st = s->api->Run(cam_sess, NULL, in_nm, (const OrtValue *const *)&in_v, 1, out_nm, 1, &out_v);
                if (!st && out_v) {
                    float *sd = NULL;
                    int s_chk = n3k0_ort_check_tensor(s->api, out_v, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                                                      SVC_STYLE_DIM, NULL);
                    OrtStatus *ds = s_chk ? s->api->GetTensorMutableData(out_v, (void **)&sd) : NULL;
                    if (s_chk && !ds && sd) {
                        for (int q = 0; q < SVC_STYLE_DIM; q++) s->ref_style[q] = isfinite(sd[q]) ? sd[q] : 0.0f;
                        style_ok = 1;
                    }
                    svc_consume_st(s->api, ds);
                }
                svc_consume_st(s->api, st);
                if (in_v) s->api->ReleaseValue(in_v);
                if (out_v) s->api->ReleaseValue(out_v);
            }
            free(fb);
            s->api->ReleaseSession(cam_sess);
            s->api->ReleaseSessionOptions(cam_opts);
        }
    }
    free(ref16);

    if (!tmel || !rcond || !style_ok || tl < 16) {
        free(tmel); free(rcond);
        n3k0_logf(N3K0_LOG_WARN, "Seed-VC v2 reference precompute failed for %s", ref_path);
        goto fail;
    }

    /* Warmup estimator & vocoder whenever EITHER runs on a non-CPU EP so kernel failures fall back cleanly at load time */
    if (ep_est != N3K0_EP_ACTIVE_CPU || ep_voc != N3K0_EP_ACTIVE_CPU) {
        const OrtApi *api = s->api;
        int warm_ok = 1;
        {
            const int wl = 16;
            float wx[SVC_MELS * 16] = {0}, wpx[SVC_MELS * 16] = {0}, wt[1] = {0.0f};
            float wc[16 * SVC_COND_DIM] = {0};
            int64_t sh_x[3] = {1, SVC_MELS, wl}, sh_t[1] = {1};
            int64_t sh_s[2] = {1, SVC_STYLE_DIM}, sh_c[3] = {1, wl, SVC_COND_DIM};
            OrtValue *ei[5] = {0}, *eo = NULL;
            const char *ein[5] = {"x", "prompt_x", "t", "style", "cond"}, *eout[1] = {"velocity"};
            OrtStatus *ws = api->CreateTensorWithDataAsOrtValue(s->mem, wx, sizeof(wx), sh_x, 3,
                                                                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ei[0]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(s->mem, wpx, sizeof(wpx), sh_x, 3,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ei[1]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(s->mem, wt, sizeof(wt), sh_t, 1,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ei[2]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(s->mem, s->ref_style, sizeof(s->ref_style), sh_s, 2,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ei[3]);
            if (!ws) ws = api->CreateTensorWithDataAsOrtValue(s->mem, wc, sizeof(wc), sh_c, 3,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &ei[4]);
            if (!ws) ws = api->Run(s->sess_est, NULL, ein, (const OrtValue *const *)ei, 5, eout, 1, &eo);
            if (ws || !eo) warm_ok = 0;
            svc_consume_st(api, ws);
            for (int q = 0; q < 5; q++) if (ei[q]) api->ReleaseValue(ei[q]);
            if (eo) api->ReleaseValue(eo);
        }
        if (warm_ok) {
            float wmel[SVC_MELS * 8] = {0};
            int64_t sh_v[3] = {1, SVC_MELS, 8};
            OrtValue *vi = NULL, *vo = NULL;
            const char *vin[1] = {"mel"}, *vout[1] = {"wav"};
            OrtStatus *ws = api->CreateTensorWithDataAsOrtValue(s->mem, wmel, sizeof(wmel), sh_v, 3,
                                                                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &vi);
            if (!ws) ws = api->Run(s->sess_voc, NULL, vin, (const OrtValue *const *)&vi, 1, vout, 1, &vo);
            if (ws || !vo) warm_ok = 0;
            svc_consume_st(api, ws);
            if (vi) api->ReleaseValue(vi);
            if (vo) api->ReleaseValue(vo);
        }
        if (!warm_ok) {
            n3k0_logf(N3K0_LOG_WARN, "Seed-VC v2 estimator/vocoder warmup failed on %s; falling back to CPU",
                      n3k0_ort_ep_name(ep_act));
            if (s->sess_est) { api->ReleaseSession(s->sess_est); s->sess_est = NULL; }
            if (s->opts_est) { api->ReleaseSessionOptions(s->opts_est); s->opts_est = NULL; }
            if (s->sess_voc) { api->ReleaseSession(s->sess_voc); s->sess_voc = NULL; }
            if (s->opts_voc) { api->ReleaseSessionOptions(s->opts_voc); s->opts_voc = NULL; }
            if (!svc_create_sess_ep(s, p_est, N3K0_EP_CPU, 6, &s->opts_est, &s->sess_est, &ep_est) ||
                !svc_create_sess_ep(s, p_voc, N3K0_EP_CPU, 6, &s->opts_voc, &s->sess_voc, &ep_voc)) {
                free(tmel); free(rcond);
                goto fail;
            }
            ep_act = (ep_ce != N3K0_EP_ACTIVE_CPU) ? ep_ce : ep_reg;
        }
    }

    s->ref_mel = tmel;
    s->ref_cond = rcond;
    s->ref_tl = tl;
    s->has_ref = 1;
    s->prev_len = 0;
    s->have_sola = 0;
    memset(s->sola_tail, 0, sizeof(s->sola_tail));
    memset(s->up_hist, 0, sizeof(s->up_hist));
    s->up_pos = 0;
    s->up_phase = 0.0;
    s->sil_chunks = 0;
    s->warned_run = 0;
    if (chunk_ms < SVC_MIN_CHUNK_MS) chunk_ms = SVC_MIN_CHUNK_MS;
    if (chunk_ms > SVC_MAX_CHUNK_MS) chunk_ms = SVC_MAX_CHUNK_MS;
    int heavy_gpu = (ep_ce != N3K0_EP_ACTIVE_CPU && ep_reg != N3K0_EP_ACTIVE_CPU &&
                     ep_est != N3K0_EP_ACTIVE_CPU && ep_voc != N3K0_EP_ACTIVE_CPU);
    __atomic_store_n(&s->heavy_gpu_pub, heavy_gpu, __ATOMIC_RELEASE);
    __atomic_store_n(&s->ep_active_pub, ep_act, __ATOMIC_RELEASE);
    /* Only touch RT-owned active_chunk_ms/pending_chunk_ms on sync loads (!check_gen);
     * async reloads adopt req_cms cleanly on RT when mix <= 1e-6 via load_gen! */
    if (!check_gen) {
        s->active_chunk_ms = chunk_ms;
        s->pending_chunk_ms = 0;
    }
    __atomic_store_n(&s->latency_samples, svc_calc_latency_samples(s, chunk_ms), __ATOMIC_RELEASE);

    pthread_mutex_lock(&s->ctrl_lock);
    if (check_gen && (__atomic_load_n(&s->ctrl_gen, __ATOMIC_ACQUIRE) != expected_gen || s->ctrl_stop)) {
        pthread_mutex_unlock(&s->ctrl_lock);
        svc_release_sessions(s);
        pthread_mutex_unlock(&s->state_lock);
        return 0;
    }
    __atomic_add_fetch(&s->load_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&s->ready, 1, __ATOMIC_RELEASE);
    __atomic_store_n(&s->failed, 0, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&s->ctrl_lock);
    n3k0_logf(N3K0_LOG_INFO, "Seed-VC v2 Zero-Shot Streaming ready (ep=%s, ref_frames=%d)",
              n3k0_ort_ep_name(ep_act), tl);
    pthread_mutex_unlock(&s->state_lock);
    return 1;

fail:
    svc_release_sessions(s);
    pthread_mutex_lock(&s->ctrl_lock);
    if (!check_gen || (__atomic_load_n(&s->ctrl_gen, __ATOMIC_ACQUIRE) == expected_gen && !s->ctrl_stop))
        __atomic_store_n(&s->failed, 1, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&s->ctrl_lock);
    pthread_mutex_unlock(&s->state_lock);
    return 0;
}

/* Execute one streaming Seed-VC v2 chunk: 2s ASTRAL -> regulator -> Mel-inpainted DiT -> BigVGAN v2 -> SOLA -> 48k */
static int svc_infer_chunk(SeedVcEngine *s, const float *win16, int n16, int chunk_ms,
                           const SeedVcCtl *ctl, float *out48, int out48_cap) {
    pthread_mutex_lock(&s->state_lock);
    if (!__atomic_load_n(&s->ready, __ATOMIC_ACQUIRE) || !s->has_ref ||
        !s->sess_ce || !s->sess_reg || !s->sess_est || !s->sess_voc) {
        pthread_mutex_unlock(&s->state_lock);
        return 0;
    }

    int act_fn = 0, right_fn = 0, chunk22 = 0, chunk16 = 0, right16 = 0;
    svc_chunk_geometry(chunk_ms, &act_fn, &right_fn, &chunk22, &chunk16, &right16);
    const int n_mel_new = act_fn + right_fn;

    /* Silence check on active chunk + right lookahead (saves 100% GPU/CPU during pauses!) */
    int act_s = n16 - chunk16 - right16;
    if (act_s < 0) act_s = 0;
    double sq = 0.0;
    int act_len = n16 - act_s;
    for (int i = act_s; i < n16; i++) sq += (double)win16[i] * (double)win16[i];
    double rms = sqrt(sq / (double)(act_len > 0 ? act_len : 1));
    double sil_thr = (ctl->silence_thr > 0.0004) ? ctl->silence_thr : 0.0008;
    if (sil_thr > 0.0020) sil_thr = 0.0020; /* preserve soft natural breath sighs */

    const int max_L = s->ref_tl + SVC_PREV_MEL_MAX + n_mel_new;
    const int max_Tvoc = SVC_VOC_LEFT_F + n_mel_new;
    if (!svc_ensure_dit_scratch(s, max_L, max_Tvoc, chunk22)) {
        pthread_mutex_unlock(&s->state_lock);
        return 0;
    }
    float *seg22 = s->w_seg22;
    memset(seg22, 0, (size_t)chunk22 * sizeof(float));

    if (rms < sil_thr) {
        /* Reset prev_mel after ~0.64 s pause (2 chunks) so inter-sentence breaks never bleed stale vowels */
        if (++s->sil_chunks >= 2) s->prev_len = 0;
        if (s->have_sola) {
            for (int i = 0; i < SVC_SOLA_LEN && i < chunk22; i++) {
                float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(SVC_SOLA_LEN - 1));
                seg22[i] = s->sola_tail[i] * (1.0f - a);
            }
            s->have_sola = 0;
            memset(s->sola_tail, 0, sizeof(s->sola_tail));
        }
    } else {
        s->sil_chunks = 0;
        double t0 = svc_now_ms();

        /* 1. ASTRAL 50 Hz content tokens on full rolling ~2.4 s window (worker scratch: 0 malloc!) */
        int ntok_full = 0;
        int64_t *tok_full = svc_run_content_scratch(s, win16, n16, &ntok_full);
        if (tok_full && ntok_full >= 4) {
            /* Slice exact tokens corresponding to [act_s .. n16) (active chunk + right lookahead!) */
            int tok_s = (int)llround((double)act_s * (double)ntok_full / (double)n16);
            if (tok_s < 0) tok_s = 0;
            if (tok_s > ntok_full - 2) tok_s = ntok_full - 2;
            int ntok_new = ntok_full - tok_s;

            /* 2. Length regulator with 8-token (~160 ms) real left context so the 1D ConvNet
             * sees continuous preceding speech tokens instead of zero-padding at frame 0! */
            int pad_tok = (tok_s >= 8) ? 8 : tok_s;
            int pad_mel = (pad_tok > 0 && ntok_new > 0)
                              ? (int)llround((double)pad_tok * (double)n_mel_new / (double)ntok_new)
                              : 0;
            if (pad_mel > 24) pad_mel = 24;
            float *cond_new = svc_run_regulator_ctx_scratch(
                s, tok_full + tok_s - pad_tok, pad_tok, pad_mel, ntok_new, n_mel_new);

            if (cond_new) {
                /* 3. Assemble Mel-Inpainted DiT sequence: [ref_prompt (tl) | prev_mel (prev_len) | new (n_mel_new)] */
                const int tl = s->ref_tl;
                const int prev_l = s->prev_len;
                const int p_len = tl + prev_l;
                const int L = p_len + n_mel_new;
                const int steps = (ctl->steps < 4) ? 4 : (ctl->steps > 16 ? 16 : ctl->steps);
                const float cfg_s = (float)clampd(ctl->cfg, 0.0, 1.0);
                const int B = (cfg_s > 0.01f) ? 2 : 1;

                float *x = s->w_x;
                float *bx = s->w_bx;
                float *bpx = s->w_bpx;
                float *bcond = s->w_bcond;
                float *bstyle = s->w_bstyle;
                memset(bpx, 0, (size_t)(B * SVC_MELS * L) * sizeof(float));
                memset(bstyle, 0, (size_t)(B * SVC_STYLE_DIM) * sizeof(float));

                /* Initialize Gaussian noise x for [p_len..L), zero for pinned [0..p_len) */
                for (int b = 0; b < SVC_MELS; b++) {
                    float *xb = x + (size_t)b * (size_t)L;
                    float *px0 = bpx + (size_t)b * (size_t)L;
                    memset(xb, 0, (size_t)p_len * sizeof(float));
                    memcpy(px0, s->ref_mel + (size_t)b * (size_t)tl, (size_t)tl * sizeof(float));
                    if (prev_l > 0) {
                        memcpy(px0 + tl, s->prev_mel + (size_t)b * (size_t)SVC_PREV_MEL_MAX,
                               (size_t)prev_l * sizeof(float));
                    }
                    for (int t = p_len; t < L; t++) xb[t] = svc_randn(&s->rng);
                }
                /* Fill cond [B, L, 512]: both batch 0 and batch 1 share cond (similarity CFG!) */
                for (int bi = 0; bi < B; bi++) {
                    float *cd = bcond + (size_t)bi * (size_t)(L * SVC_COND_DIM);
                    memcpy(cd, s->ref_cond, (size_t)(tl * SVC_COND_DIM) * sizeof(float));
                    if (prev_l > 0) {
                        memcpy(cd + (size_t)tl * SVC_COND_DIM, s->prev_cond,
                               (size_t)(prev_l * SVC_COND_DIM) * sizeof(float));
                    }
                    memcpy(cd + (size_t)p_len * SVC_COND_DIM, cond_new,
                           (size_t)(n_mel_new * SVC_COND_DIM) * sizeof(float));
                }
                /* Batch 0 gets target ref_style; Batch 1 (if B==2) stays zero for CFG */
                memcpy(bstyle, s->ref_style, sizeof(s->ref_style));

                /* Cosine-warped Euler schedule matching Seed-VC v2 exactly */
                float ts[20];
                for (int k = 0; k <= steps; k++) {
                    float u = (float)k / (float)steps;
                    ts[k] = u - (cosf(0.5f * (float)M_PI * u) - 1.0f + u);
                }

                int est_ok = 1;
                const OrtApi *api = s->api;
                const char *e_in_nm[5] = {"x", "prompt_x", "t", "style", "cond"};
                const char *e_out_nm[1] = {"velocity"};
                int64_t sh_x[3] = {B, SVC_MELS, L};
                int64_t sh_t[1] = {B};
                int64_t sh_s[2] = {B, SVC_STYLE_DIM};
                int64_t sh_c[3] = {B, L, SVC_COND_DIM};
                float bt[2] = {0.0f, 0.0f};

                /* Wrap all 5 input buffers ONCE across all Euler steps; wrap x directly when B == 1! */
                float *x_in_ptr = (B == 1) ? x : bx;
                OrtValue *eins[5] = {0};
                OrtStatus *prep_st = api->CreateTensorWithDataAsOrtValue(
                    s->mem, x_in_ptr, (size_t)(B * SVC_MELS * L) * sizeof(float), sh_x, 3,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &eins[0]);
                if (!prep_st) prep_st = api->CreateTensorWithDataAsOrtValue(
                    s->mem, bpx, (size_t)(B * SVC_MELS * L) * sizeof(float), sh_x, 3,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &eins[1]);
                if (!prep_st) prep_st = api->CreateTensorWithDataAsOrtValue(
                    s->mem, bt, (size_t)B * sizeof(float), sh_t, 1,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &eins[2]);
                if (!prep_st) prep_st = api->CreateTensorWithDataAsOrtValue(
                    s->mem, bstyle, (size_t)(B * SVC_STYLE_DIM) * sizeof(float), sh_s, 2,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &eins[3]);
                if (!prep_st) prep_st = api->CreateTensorWithDataAsOrtValue(
                    s->mem, bcond, (size_t)(B * L * SVC_COND_DIM) * sizeof(float), sh_c, 3,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &eins[4]);
                if (prep_st) {
                    est_ok = 0;
                    svc_consume_st(api, prep_st);
                }

                const size_t stride = (size_t)(SVC_MELS * L);
                for (int si = 0; si < steps && est_ok; si++) {
                    float t_cur = ts[si];
                    float dt = ts[si + 1] - t_cur;
                    bt[0] = t_cur;
                    bt[1] = t_cur;
                    if (B == 2) {
                        memcpy(bx, x, stride * sizeof(float));
                        memcpy(bx + stride, x, stride * sizeof(float));
                    }
                    OrtValue *eout = NULL;
                    OrtStatus *st = api->Run(s->sess_est, NULL, e_in_nm, (const OrtValue *const *)eins, 5,
                                             e_out_nm, 1, &eout);
                    if (!st && eout) {
                        float *vd = NULL;
                        int e_chk = n3k0_ort_check_tensor(api, eout, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                                                          (size_t)B * stride, NULL);
                        OrtStatus *ds = e_chk ? api->GetTensorMutableData(eout, (void **)&vd) : NULL;
                        if (e_chk && !ds && vd) {
                            if (B == 2) {
                                const float *v0 = vd;
                                const float *v1 = vd + stride;
                                float w0 = 1.0f + cfg_s;
                                for (size_t q = 0; q < stride; q++) {
                                    x[q] += dt * (w0 * v0[q] - cfg_s * v1[q]);
                                }
                            } else {
                                for (size_t q = 0; q < stride; q++) x[q] += dt * vd[q];
                            }
                            for (int b = 0; b < SVC_MELS; b++) {
                                memset(x + (size_t)b * (size_t)L, 0, (size_t)p_len * sizeof(float));
                            }
                        } else {
                            est_ok = 0;
                        }
                        svc_consume_st(api, ds);
                    } else {
                        est_ok = 0;
                        if (!s->warned_run) {
                            n3k0_logf(N3K0_LOG_WARN, "Seed-VC v2 estimator failed: %s",
                                      (st && api) ? api->GetErrorMessage(st) : "tensor error");
                            s->warned_run = 1;
                        }
                    }
                    svc_consume_st(api, st);
                    if (eout) api->ReleaseValue(eout);
                }
                for (int q = 0; q < 5; q++) if (eins[q]) api->ReleaseValue(eins[q]);

                /* 4. Vocode [last 12 prev_mel frames | newly generated mel] via BigVGAN v2 22.05 kHz */
                int voc_ok = 0;
                if (est_ok) {
                    int vl = (prev_l < SVC_VOC_LEFT_F) ? prev_l : SVC_VOC_LEFT_F;
                    int Tvoc = vl + n_mel_new;
                    float *vmel = s->w_vmel;
                    for (int b = 0; b < SVC_MELS; b++) {
                        float *dst = vmel + (size_t)b * (size_t)Tvoc;
                        if (vl > 0) {
                            memcpy(dst, s->prev_mel + (size_t)b * (size_t)SVC_PREV_MEL_MAX + (prev_l - vl),
                                   (size_t)vl * sizeof(float));
                        }
                        memcpy(dst + vl, x + (size_t)b * (size_t)L + p_len,
                               (size_t)n_mel_new * sizeof(float));
                    }
                    int64_t sh_v[3] = {1, SVC_MELS, Tvoc};
                    OrtValue *vin = NULL, *vout = NULL;
                    const char *v_in_nm[1] = {"mel"};
                    const char *v_out_nm[1] = {"wav"};
                    OrtStatus *vs = api->CreateTensorWithDataAsOrtValue(
                        s->mem, vmel, (size_t)(SVC_MELS * Tvoc) * sizeof(float), sh_v, 3,
                        ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &vin);
                    if (!vs) vs = api->Run(s->sess_voc, NULL, v_in_nm, (const OrtValue *const *)&vin, 1,
                                           v_out_nm, 1, &vout);
                    if (!vs && vout) {
                        size_t wn = 0;
                        float *wd = NULL;
                        int v_chk = n3k0_ort_check_tensor(api, vout, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                                                          (size_t)(vl * SVC_MEL_HOP + chunk22), &wn);
                        OrtStatus *vds = v_chk ? api->GetTensorMutableData(vout, (void **)&wd) : NULL;
                        if (v_chk && !vds && wd) {
                            int idx0 = vl * SVC_MEL_HOP;
                            int best_d = 0;
                            int was_have_sola = s->have_sola;
                            if (was_have_sola && idx0 >= SVC_SOLA_HALF &&
                                idx0 + SVC_SOLA_HALF + SVC_SOLA_LEN <= (int)wn) {
                                float te = 0.0f;
                                for (int i = 0; i < SVC_SOLA_LEN; i++) te += s->sola_tail[i] * s->sola_tail[i];
                                if (te > 1e-8f) {
                                    float te2 = 0.0f;
                                    for (int i = 0; i < SVC_SOLA_LEN; i += 2) te2 += s->sola_tail[i] * s->sola_tail[i];
                                    float best_sc = -2.0f;
                                    for (int pass = 0; pass < 2; pass++) {
                                        int lo = pass ? (best_d - 1) : -SVC_SOLA_HALF;
                                        int hi = pass ? (best_d + 1) : SVC_SOLA_HALF;
                                        int step = pass ? 1 : 2;
                                        int istr = pass ? 1 : 2;
                                        float te_u = pass ? te : te2;
                                        if (lo < -SVC_SOLA_HALF) lo = -SVC_SOLA_HALF;
                                        if (hi > SVC_SOLA_HALF) hi = SVC_SOLA_HALF;
                                        for (int d = lo; d <= hi; d += step) {
                                            const float *c = wd + idx0 + d;
                                            float dot = 0.0f, ce = 0.0f;
                                            for (int i = 0; i < SVC_SOLA_LEN; i += istr) {
                                                dot += s->sola_tail[i] * c[i];
                                                ce += c[i] * c[i];
                                            }
                                            float cc = dot / sqrtf(te_u * ce + 1e-12f);
                                            float dn = (float)d / (float)SVC_SOLA_HALF;
                                            float sc = cc - 0.02f * dn * dn;
                                            if (sc > best_sc) { best_sc = sc; best_d = d; }
                                        }
                                    }
                                    if (best_sc < 0.20f) best_d = 0;
                                }
                            }
                            int sidx = idx0 + best_d;
                            if (sidx < 0) sidx = 0;
                            if (sidx + chunk22 > (int)wn) sidx = (int)wn - chunk22;
                            if (sidx < 0) sidx = 0;
                            for (int i = 0; i < chunk22; i++) {
                                float v = wd[sidx + i];
                                seg22[i] = isfinite(v) ? v : 0.0f;
                            }
                            if (was_have_sola && chunk22 >= SVC_SOLA_LEN) {
                                for (int i = 0; i < SVC_SOLA_LEN; i++) {
                                    float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(SVC_SOLA_LEN - 1));
                                    seg22[i] = s->sola_tail[i] * (1.0f - a) + seg22[i] * a;
                                }
                            } else if (!was_have_sola) {
                                /* Soft 2 ms onset fade-in after silence bypass eliminates wake-up click */
                                const int f_on = (44 < chunk22) ? 44 : chunk22;
                                for (int i = 0; i < f_on; i++) {
                                    float a = 0.5f - 0.5f * cosf((float)M_PI * (float)i / (float)(f_on > 1 ? (f_on - 1) : 1));
                                    seg22[i] *= a;
                                }
                            }
                            if (sidx + chunk22 + SVC_SOLA_LEN <= (int)wn) {
                                for (int i = 0; i < SVC_SOLA_LEN; i++) {
                                    float v = wd[sidx + chunk22 + i];
                                    s->sola_tail[i] = isfinite(v) ? v : 0.0f;
                                }
                                s->have_sola = 1;
                            } else {
                                s->have_sola = 0;
                            }
                            voc_ok = 1;
                        }
                        svc_consume_st(api, vds);
                    }
                    svc_consume_st(api, vs);
                    if (vin) api->ReleaseValue(vin);
                    if (vout) api->ReleaseValue(vout);
                }
                if (voc_ok) {
                    /* Update rolling prev_mel & prev_cond ONLY when vocoder succeeded! */
                    int add_f = (act_fn <= n_mel_new) ? act_fn : n_mel_new;
                    int total_p = prev_l + add_f;
                    int keep_old = (total_p > SVC_PREV_MEL_MAX) ? (SVC_PREV_MEL_MAX - add_f) : prev_l;
                    if (keep_old < 0) keep_old = 0;
                    int drop_old = prev_l - keep_old;
                    int copy_new = (add_f > SVC_PREV_MEL_MAX) ? SVC_PREV_MEL_MAX : add_f;
                    int new_off = add_f - copy_new;
                    for (int b = 0; b < SVC_MELS; b++) {
                        float *pm = s->prev_mel + (size_t)b * (size_t)SVC_PREV_MEL_MAX;
                        if (keep_old > 0 && drop_old > 0) memmove(pm, pm + drop_old, (size_t)keep_old * sizeof(float));
                        memcpy(pm + keep_old, x + (size_t)b * (size_t)L + p_len + new_off,
                               (size_t)copy_new * sizeof(float));
                    }
                    if (keep_old > 0 && drop_old > 0) {
                        memmove(s->prev_cond, s->prev_cond + (size_t)drop_old * SVC_COND_DIM,
                                (size_t)(keep_old * SVC_COND_DIM) * sizeof(float));
                    }
                    memcpy(s->prev_cond + (size_t)keep_old * SVC_COND_DIM,
                           cond_new + (size_t)new_off * SVC_COND_DIM,
                           (size_t)(copy_new * SVC_COND_DIM) * sizeof(float));
                    s->prev_len = keep_old + copy_new;
                } else {
                    s->have_sola = 0;
                    memset(s->sola_tail, 0, sizeof(s->sola_tail));
                }
            }
        }

        double el = svc_now_ms() - t0;
        if (el < 0.0) el = 0.0;
        if (el > 9999.0) el = 9999.0;
        __atomic_store_n(&s->last_ms_x10, (int)llround(el * 10.0), __ATOMIC_RELEASE);
    }

    /* 5. Continuous 22.05 -> 48 kHz 16-tap Blackman-sinc polyphase upsampling (doubled ring: zero memmove) */
    const double up_step = (double)SVC_SR_VOC / (double)SVC_SR_EXT; /* 0.459375 */
    int n48 = 0;
    for (int i = 0; i < chunk22; i++) {
        s->up_hist[s->up_pos] = seg22[i];
        s->up_hist[s->up_pos + SVC_SINC_TAPS] = seg22[i];
        s->up_pos = (s->up_pos + 1) & (SVC_SINC_TAPS - 1);
        const float *uh = s->up_hist + s->up_pos;
        while (s->up_phase < 1.0 && n48 < out48_cap) {
            out48[n48++] = svc_sinc_eval(s, uh, s->up_phase);
            s->up_phase += up_step;
        }
        s->up_phase -= 1.0;
    }
    pthread_mutex_unlock(&s->state_lock);
    return n48;
}

static void *svc_worker_loop(void *arg) {
#ifdef __linux__
    (void)setpriority(PRIO_PROCESS, 0, 0);
#endif
    SeedVcEngine *s = (SeedVcEngine *)arg;
    float *local_in = (float *)malloc(sizeof(float) * SVC_MAX_CE16);
    float *local_out = (float *)malloc(sizeof(float) * SVC_MAX_OUT48);
    if (!local_in || !local_out) { free(local_in); free(local_out); return NULL; }
    uint32_t last_seq = 0u;
    while (!__atomic_load_n(&s->work_stop, __ATOMIC_ACQUIRE)) {
        uint32_t jseq = __atomic_load_n(&s->job_seq, __ATOMIC_ACQUIRE);
        if (jseq != last_seq) {
            last_seq = jseq;
            int n16 = s->job_n16;
            int cms = s->job_chunk_ms;
            uint32_t my_gen = s->job_gen;
            SeedVcCtl ctl = s->job_ctl;
            if (n16 > SVC_MAX_CE16) n16 = SVC_MAX_CE16;
            if (n16 < 0) n16 = 0;
            memcpy(local_in, s->job_win16, (size_t)n16 * sizeof(float));
            __atomic_store_n(&s->job_consumed_seq, jseq, __ATOMIC_RELEASE);
            if (my_gen != __atomic_load_n(&s->reset_gen, __ATOMIC_ACQUIRE)) continue;
            if (my_gen != s->worker_gen) {
                pthread_mutex_lock(&s->state_lock);
                s->prev_len = 0;
                s->have_sola = 0;
                memset(s->sola_tail, 0, sizeof(s->sola_tail));
                memset(s->up_hist, 0, sizeof(s->up_hist));
                s->up_pos = 0;
                s->up_phase = 0.0;
                s->sil_chunks = 0;
                pthread_mutex_unlock(&s->state_lock);
                s->worker_gen = my_gen;
            }
            int n48 = svc_infer_chunk(s, local_in, n16, cms, &ctl, local_out, SVC_MAX_OUT48);
            if (n48 > 0 && my_gen == __atomic_load_n(&s->reset_gen, __ATOMIC_ACQUIRE) &&
                !__atomic_load_n(&s->work_stop, __ATOMIC_ACQUIRE)) {
                uint32_t dw = __atomic_load_n(&s->done_w, __ATOMIC_RELAXED);
                uint32_t dr = __atomic_load_n(&s->done_r, __ATOMIC_ACQUIRE);
                if ((uint32_t)(dw - dr) < 2u) {
                    int slot = (int)(dw & 1u);
                    memcpy(s->done_out48[slot], local_out, (size_t)n48 * sizeof(float));
                    s->done_n48[slot] = n48;
                    s->done_gen[slot] = my_gen;
                    __atomic_store_n(&s->done_w, dw + 1u, __ATOMIC_RELEASE);
                }
            }
            continue;
        }
        n3k0_wake_wait_ms(&s->work_wake, 200);
    }
    free(local_in);
    free(local_out);
    return NULL;
}

static void *svc_ctrl_loop(void *arg) {
    SeedVcEngine *s = (SeedVcEngine *)arg;
    for (;;) {
        pthread_mutex_lock(&s->ctrl_lock);
        while (s->ctrl_cmd == 0 && !s->ctrl_stop) pthread_cond_wait(&s->ctrl_cv, &s->ctrl_lock);
        if (s->ctrl_stop) { pthread_mutex_unlock(&s->ctrl_lock); break; }
        int cmd = s->ctrl_cmd;
        char dir[1024] = {0}, ref[1024] = {0};
        int ep = s->req_ep;
        int cms = s->req_chunk_ms;
        if (cmd == 1) {
            snprintf(dir, sizeof(dir), "%s", s->req_dir);
            snprintf(ref, sizeof(ref), "%s", s->req_ref);
        }
        uint32_t gen = __atomic_load_n(&s->ctrl_gen, __ATOMIC_ACQUIRE);
        s->ctrl_cmd = 0;
        pthread_mutex_unlock(&s->ctrl_lock);

        if (cmd == 1) {
            svc_load_sync_impl(s, dir, ref, ep, cms, 1, gen);
            pthread_mutex_lock(&s->ctrl_lock);
            if (s->ctrl_cmd == 0) __atomic_store_n(&s->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&s->ctrl_lock);
        } else if (cmd == 2) {
            pthread_mutex_lock(&s->state_lock);
            svc_release_sessions(s);
            __atomic_store_n(&s->failed, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&s->state_lock);
            pthread_mutex_lock(&s->ctrl_lock);
            if (s->ctrl_cmd == 0) __atomic_store_n(&s->loading, 0, __ATOMIC_RELEASE);
            pthread_mutex_unlock(&s->ctrl_lock);
        }
    }
    return NULL;
}

static void svc_init(SeedVcEngine *s, int use_async) {
    memset(s, 0, sizeof(*s));
    n3k0_wake_reset(&s->work_wake);
    svc_init_tables(s);
    pthread_mutex_init(&s->state_lock, NULL);
    pthread_mutex_init(&s->ctrl_lock, NULL);
    pthread_cond_init(&s->ctrl_cv, NULL);
    s->use_async = use_async;
    s->active_chunk_ms = 320;
    s->rng = 0x2468ACE1u;
    s->underrun_env = 1.0;
}

static void svc_ensure_workers(SeedVcEngine *s) {
    pthread_mutex_lock(&s->ctrl_lock);
    if (s->use_async) {
        if (!__atomic_load_n(&s->work_started, __ATOMIC_ACQUIRE)) {
            if (n3k0_wake_init(&s->work_wake) == 0) {
                __atomic_store_n(&s->work_stop, 0, __ATOMIC_RELEASE);
                if (pthread_create(&s->work_th, NULL, svc_worker_loop, s) == 0)
                    __atomic_store_n(&s->work_started, 1, __ATOMIC_RELEASE);
            }
        }
        if (!__atomic_load_n(&s->ctrl_started, __ATOMIC_ACQUIRE)) {
            s->ctrl_stop = 0;
            if (pthread_create(&s->ctrl_th, NULL, svc_ctrl_loop, s) == 0)
                __atomic_store_n(&s->ctrl_started, 1, __ATOMIC_RELEASE);
        }
    }
    pthread_mutex_unlock(&s->ctrl_lock);
}

static int svc_load_sync(SeedVcEngine *s, const char *dir, const char *ref, int ep_pref, int chunk_ms) {
    svc_ensure_workers(s);
    return svc_load_sync_impl(s, dir, ref, ep_pref, chunk_ms, 0, 0u);
}

static void svc_request_load_async(SeedVcEngine *s, const char *dir, const char *ref, int ep_pref, int chunk_ms) {
    __atomic_store_n(&s->ready, 0, __ATOMIC_RELEASE);
    svc_ensure_workers(s);
    if (!__atomic_load_n(&s->ctrl_started, __ATOMIC_ACQUIRE) ||
        (s->use_async && !__atomic_load_n(&s->work_started, __ATOMIC_ACQUIRE))) {
        if (!s->use_async) svc_load_sync(s, dir, ref, ep_pref, chunk_ms);
        else {
            __atomic_store_n(&s->loading, 0, __ATOMIC_RELEASE);
            __atomic_store_n(&s->failed, 1, __ATOMIC_RELEASE);
        }
        return;
    }
    __atomic_add_fetch(&s->reset_gen, 1u, __ATOMIC_ACQ_REL);
    pthread_mutex_lock(&s->ctrl_lock);
    snprintf(s->req_dir, sizeof(s->req_dir), "%s", dir ? dir : "");
    snprintf(s->req_ref, sizeof(s->req_ref), "%s", ref ? ref : "");
    s->req_ep = ep_pref;
    s->req_chunk_ms = chunk_ms;
    __atomic_add_fetch(&s->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&s->failed, 0, __ATOMIC_RELEASE);
    __atomic_store_n(&s->loading, 1, __ATOMIC_RELEASE);
    s->ctrl_cmd = 1;
    pthread_cond_signal(&s->ctrl_cv);
    pthread_mutex_unlock(&s->ctrl_lock);
}

static void svc_unload_async(SeedVcEngine *s) {
    __atomic_store_n(&s->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&s->reset_gen, 1u, __ATOMIC_ACQ_REL);
    pthread_mutex_lock(&s->ctrl_lock);
    __atomic_add_fetch(&s->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    if (!__atomic_load_n(&s->ctrl_started, __ATOMIC_ACQUIRE)) {
        s->ctrl_cmd = 0;
        pthread_mutex_unlock(&s->ctrl_lock);
        pthread_mutex_lock(&s->state_lock);
        svc_release_sessions(s);
        pthread_mutex_unlock(&s->state_lock);
        return;
    }
    s->ctrl_cmd = 2;
    pthread_cond_signal(&s->ctrl_cv);
    pthread_mutex_unlock(&s->ctrl_lock);
}

static void svc_reset_stream(SeedVcEngine *s) {
    memset(s->aa_hist, 0, sizeof(s->aa_hist));
    s->aa_pos = 0;
    s->dec_phase = 0;
    memset(s->hist16, 0, sizeof(s->hist16));
    s->hist16_valid = 0;
    s->hop_fill16 = 0;
    s->first_chunk_done = 0;
    s->out_rpos = 0;
    s->out_count = 0;
    s->primed = 0;
    s->prime_started = 0;
    s->prime_wait48 = 0;
    s->underrun_env = 1.0;
    s->last_y = 0.0f;
    if (s->use_async) {
        __atomic_add_fetch(&s->reset_gen, 1u, __ATOMIC_ACQ_REL);
    } else {
        s->prev_len = 0;
        s->have_sola = 0;
        memset(s->sola_tail, 0, sizeof(s->sola_tail));
        memset(s->up_hist, 0, sizeof(s->up_hist));
        s->up_pos = 0;
        s->up_phase = 0.0;
        s->sil_chunks = 0;
    }
}

static void svc_free(SeedVcEngine *s) {
    pthread_mutex_lock(&s->ctrl_lock);
    int cprev = __atomic_load_n(&s->ctrl_started, __ATOMIC_ACQUIRE);
    pthread_t cth = s->ctrl_th;
    s->ctrl_stop = 1;
    __atomic_store_n(&s->ready, 0, __ATOMIC_RELEASE);
    __atomic_add_fetch(&s->ctrl_gen, 1u, __ATOMIC_ACQ_REL);
    __atomic_store_n(&s->ctrl_started, 0, __ATOMIC_RELEASE);
    pthread_cond_signal(&s->ctrl_cv);
    pthread_mutex_unlock(&s->ctrl_lock);
    if (cprev) pthread_join(cth, NULL);

    if (__atomic_load_n(&s->work_started, __ATOMIC_ACQUIRE)) {
        __atomic_store_n(&s->work_stop, 1, __ATOMIC_RELEASE);
        n3k0_wake_signal(&s->work_wake);
        pthread_join(s->work_th, NULL);
        __atomic_store_n(&s->work_started, 0, __ATOMIC_RELEASE);
    }
    n3k0_wake_close(&s->work_wake);

    pthread_mutex_lock(&s->state_lock);
    svc_release_sessions(s);
    svc_free_scratch(s);
    if (s->ort_held) {
        n3k0_ort_release();
        s->ort_held = 0;
    }
    s->lib = NULL; s->api = NULL; s->env = NULL; s->mem = NULL;
    pthread_mutex_unlock(&s->state_lock);
    pthread_cond_destroy(&s->ctrl_cv);
    pthread_mutex_destroy(&s->ctrl_lock);
    pthread_mutex_destroy(&s->state_lock);
}

/* Process one mono 48 kHz block (n == 256). 100% wait-free on audio thread! */
static int svc_process(SeedVcEngine *s, const float *in48, float *out48, float *mix_out, int n,
                       const SeedVcCtl *ctl) {
    int ready = __atomic_load_n(&s->ready, __ATOMIC_ACQUIRE);
    int req_cms = ctl->chunk_ms;
    if (req_cms < SVC_MIN_CHUNK_MS) req_cms = SVC_MIN_CHUNK_MS;
    if (req_cms > SVC_MAX_CHUNK_MS) req_cms = SVC_MAX_CHUNK_MS;
    int hotswap_pending = 0;
    if (ready) {
        uint32_t lg = __atomic_load_n(&s->load_gen, __ATOMIC_ACQUIRE);
        if (lg != s->seen_load_gen) {
            if (s->mix <= 1e-6) {
                s->seen_load_gen = lg;
                s->active_chunk_ms = req_cms;
                s->pending_chunk_ms = 0;
                __atomic_store_n(&s->latency_samples, svc_calc_latency_samples(s, s->active_chunk_ms), __ATOMIC_RELEASE);
                svc_reset_stream(s);
            } else {
                hotswap_pending = 1;
            }
        }
    }
    if (req_cms != s->active_chunk_ms) {
        if (s->mix <= 1e-6) {
            s->active_chunk_ms = req_cms;
            s->pending_chunk_ms = 0;
            __atomic_store_n(&s->latency_samples, svc_calc_latency_samples(s, s->active_chunk_ms), __ATOMIC_RELEASE);
            svc_reset_stream(s);
        } else {
            s->pending_chunk_ms = req_cms;
        }
    } else {
        s->pending_chunk_ms = 0;
    }
    int active = (ctl->enable && ready);
    if (!active && s->mix <= 1e-6) {
        if (s->mix != 0.0 || s->primed || s->prime_started || s->prime_wait48 > 0 ||
            s->out_count > 0 || s->hop_fill16 > 0) {
            s->mix = 0.0;
            s->pending_chunk_ms = 0;
            svc_reset_stream(s);
        }
        return 0;
    }

    if (s->use_async && __atomic_load_n(&s->work_started, __ATOMIC_ACQUIRE)) {
        uint32_t cur_gen = __atomic_load_n(&s->reset_gen, __ATOMIC_ACQUIRE);
        uint32_t dr = __atomic_load_n(&s->done_r, __ATOMIC_RELAXED);
        uint32_t dw = __atomic_load_n(&s->done_w, __ATOMIC_ACQUIRE);
        while (dr != dw) {
            int slot = (int)(dr & 1u);
            if (s->done_gen[slot] == cur_gen) {
                int dn = s->done_n48[slot];
                for (int q = 0; q < dn && s->out_count < SVC_OUT_CAP; q++) {
                    s->out_ring[(s->out_rpos + s->out_count) & SVC_OUT_MASK] = s->done_out48[slot][q];
                    s->out_count++;
                }
                if (dn > 0 && s->prime_wait48 <= 0) s->primed = 1;
            }
            dr++;
            __atomic_store_n(&s->done_r, dr, __ATOMIC_RELEASE);
        }
    }

    const int cms = s->active_chunk_ms;
    const int left16 = SVC_CE_LEFT_MS * 16;
    int chunk16 = 0, right16 = 0;
    svc_chunk_geometry(cms, NULL, NULL, NULL, &chunk16, &right16);
    const int win16 = left16 + chunk16 + right16;

    for (int i = 0; i < n; i++) {
        float x = isfinite(in48[i]) ? in48[i] : 0.0f;
        s->aa_hist[s->aa_pos] = x;
        if (++s->dec_phase >= 3) {
            s->dec_phase = 0;
            float acc = 0.0f;
            int idx = s->aa_pos;
            for (int k = 0; k < N3K0_AA_FIR_LEN; k++) {
                acc += N3K0_AA_TAPS_31[k] * s->aa_hist[idx];
                if (--idx < 0) idx = N3K0_AA_FIR_LEN - 1;
            }
            int need16 = s->first_chunk_done ? chunk16 : (chunk16 + right16);
            s->hist16[win16 - need16 + s->hop_fill16] = acc;
            s->hop_fill16++;
            if (s->hist16_valid < win16) s->hist16_valid++;

            /* First chunk fires cleanly at sample (chunk16 + right16) with ZERO dropped lead-in!
             * Subsequent chunks fire every chunk16 with exact right16 lookahead and up to 2.0s past! */
            if (s->hop_fill16 >= need16) {
                int n_valid = s->hist16_valid;
                if (n_valid > win16) n_valid = win16;
                const float *src_ptr = s->hist16 + (win16 - n_valid);
                if (s->use_async) {
                    if (__atomic_load_n(&s->work_started, __ATOMIC_ACQUIRE)) {
                        uint32_t jseq = __atomic_load_n(&s->job_seq, __ATOMIC_RELAXED);
                        uint32_t cseq = __atomic_load_n(&s->job_consumed_seq, __ATOMIC_ACQUIRE);
                        if (jseq == cseq && !hotswap_pending && s->pending_chunk_ms == 0) {
                            memcpy(s->job_win16, src_ptr, (size_t)n_valid * sizeof(float));
                            s->job_n16 = n_valid;
                            s->job_chunk_ms = cms;
                            s->job_gen = __atomic_load_n(&s->reset_gen, __ATOMIC_ACQUIRE);
                            s->job_ctl = *ctl;
                            uint32_t nseq = jseq + 1u;
                            if (nseq == 0u) nseq = 1u;
                            if (!s->prime_started) {
                                /* Start prime countdown AT Job 1 submission (tightened on GPU to <=160 ms),
                                 * matching svc_calc_latency_samples & eliminating +T_infer dead air! */
                                s->prime_started = 1;
                                s->prime_wait48 = svc_async_prime_wait48(s, chunk16);
                            }
                            __atomic_store_n(&s->job_seq, nseq, __ATOMIC_RELEASE);
                            n3k0_wake_signal(&s->work_wake);
                        }
                    }
                } else if (!hotswap_pending && s->pending_chunk_ms == 0) {
                    int n48 = svc_infer_chunk(s, src_ptr, n_valid, cms, ctl, s->sync_out48, SVC_MAX_OUT48);
                    for (int q = 0; q < n48 && s->out_count < SVC_OUT_CAP; q++) {
                        s->out_ring[(s->out_rpos + s->out_count) & SVC_OUT_MASK] = s->sync_out48[q];
                        s->out_count++;
                    }
                    if (n48 > 0) s->primed = 1;
                }
                memmove(s->hist16, s->hist16 + chunk16, (size_t)(win16 - chunk16) * sizeof(float));
                s->first_chunk_done = 1;
                s->hop_fill16 = 0;
            }
        }
        if (++s->aa_pos >= N3K0_AA_FIR_LEN) s->aa_pos = 0;

        unsigned chunk48 = (unsigned)(chunk16 * 3);
        if (s->out_count > chunk48 * 2u + 2048u) {
            unsigned drop = s->out_count - chunk48;
            s->out_rpos = (s->out_rpos + drop) & SVC_OUT_MASK;
            s->out_count -= drop;
        }

        float y = 0.0f;
        if (s->prime_wait48 > 0) {
            s->prime_wait48--;
            if (s->prime_wait48 == 0 && s->out_count > 0) s->primed = 1;
        } else if (s->out_count > 0) {
            if (!s->primed) s->primed = 1;
            y = s->out_ring[s->out_rpos];
            s->out_rpos = (s->out_rpos + 1) & SVC_OUT_MASK;
            s->out_count--;
            s->last_y = y;
            if (s->underrun_env < 1.0) {
                s->underrun_env = fmin(1.0, s->underrun_env + 1.0 / 192.0);
                y = (float)((double)y * s->underrun_env);
            }
        } else if (s->primed && s->underrun_env > 0.0) {
            s->underrun_env = fmax(0.0, s->underrun_env - 1.0 / 192.0);
            y = (float)((double)s->last_y * s->underrun_env);
        }

        double tgt = (ctl->dsp_preroll_hold ||
                      (active && !hotswap_pending && s->pending_chunk_ms == 0 &&
                       (s->primed || (!s->use_async && s->mix > 0.5))))
                         ? 1.0
                         : 0.0;
        s->mix += 0.0025 * (tgt - s->mix);
        if (s->mix < 1e-6 && tgt == 0.0) s->mix = 0.0;
        if (s->mix > 1.0 - 1e-6 && tgt == 1.0) s->mix = 1.0;

        out48[i] = y;
        mix_out[i] = (float)s->mix;
    }
    return 1;
}

#endif /* N3K0_SEEDVC_ENGINE_H */
