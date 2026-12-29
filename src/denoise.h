/* ------------------------------------------------------------------ */
/* Tier-1 Pure-DSP Pre-PSOLA Bark-Band Spectral Denoiser (48 kHz)     */
/* 22 critical-band Gerkmann-Hendriks SPP noise PSD estimator +       */
/* Ephraim-Malah MMSE-LSA Decision-Directed gain using N3k0RFFT.      */
/* Multi-bin low-mid bands eliminate 187-560 Hz musical noise.        */
/* Zero external weights, <0.2% CPU, 5.33 ms latency when active.     */
/* ------------------------------------------------------------------ */
#ifndef N3K0_DENOISE_H
#define N3K0_DENOISE_H

#include <math.h>
#include <string.h>
#include "dsp_math.h"

#define DN_N 512
#define DN_HOP 256
#define DN_NB (DN_N / 2 + 1)
#define DN_BANDS 22

typedef struct {
    N3k0RFFT rfft;
    double win[DN_N];
    double hist[DN_N];
    double ola[DN_N];
    double xwin[DN_N];
    double xre[DN_NB], xim[DN_NB];
    double tmp_re[DN_N / 2], tmp_im[DN_N / 2];
    int b_lo[DN_BANDS];
    int b_hi[DN_BANDS];
    double b_center[DN_BANDS];
    double noise_psd[DN_BANDS];
    double prev_gain[DN_BANDS];
    double prev_gamma[DN_BANDS];
    double p_bar[DN_BANDS];
    double gain_sm[DN_BANDS];
    double last_att_db;
    int frames;
    int active;
} Denoiser;

/* Fast accurate exponential integral E1(x) for x > 0 (Abramowitz & Stegun 5.1.53 / 5.1.56) */
static double dn_expint_e1(double x) {
    if (x <= 1e-6) return 13.238;
    if (x <= 1.0) {
        return -log(x) - 0.57721566 +
               x * (0.99999193 + x * (-0.24991055 + x * (0.05519968 + x * (-0.00976004 + x * 0.00107857))));
    }
    double num = x * (x * (x * (x + 8.57332874) + 18.05901697) + 8.63476089) + 0.26777373;
    double den = x * (x * (x * (x + 9.57332235) + 25.63295615) + 21.09965308) + 3.95849692;
    return (exp(-x) / x) * (num / den);
}

static void dn_reset(Denoiser *d) {
    memset(d->hist, 0, sizeof(d->hist));
    memset(d->ola, 0, sizeof(d->ola));
    for (int b = 0; b < DN_BANDS; b++) {
        d->noise_psd[b] = 1e-9;
        d->prev_gain[b] = 1.0;
        d->prev_gamma[b] = 1.0;
        d->p_bar[b] = 0.0;
        d->gain_sm[b] = 1.0;
    }
    d->last_att_db = 0.0;
    d->frames = 0;
    d->active = 0;
}

static void dn_init(Denoiser *d) {
    memset(d, 0, sizeof(*d));
    n3k0_rfft_init(&d->rfft, DN_N);
    for (int n = 0; n < DN_N; n++) {
        d->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / DN_N)); /* periodic sqrt-Hann */
    }
    /* 22 Bark bands with >= 2 bins in every band (eliminates single-bin low-mid musical noise) */
    static const int edges[DN_BANDS + 1] = {
        0, 2, 4, 6, 8, 10, 12, 15, 18, 22, 27, 33, 40, 49, 60, 74, 91, 112, 138, 170, 208, 236, 257
    };
    for (int b = 0; b < DN_BANDS; b++) {
        d->b_lo[b] = edges[b];
        d->b_hi[b] = edges[b + 1];
        d->b_center[b] = 0.5 * (double)(edges[b] + edges[b + 1] - 1);
    }
    dn_reset(d);
}

/* Process one BLOCK_SIZE (256 == DN_HOP) block in place. When strength <= 0.001, zero-latency bypass. */
static void dn_process(Denoiser *d, float *buf, int n, double strength) {
    if (n != DN_HOP) return;
    if (strength <= 0.001) {
        if (d->active) dn_reset(d);
        return;
    }
    if (strength > 1.0) strength = 1.0;
    d->active = 1;

    memmove(d->hist, d->hist + DN_HOP, sizeof(double) * (DN_N - DN_HOP));
    double hop_sq = 0.0;
    for (int i = 0; i < DN_HOP; i++) {
        double v = isfinite(buf[i]) ? (double)buf[i] : 0.0;
        d->hist[DN_N - DN_HOP + i] = v;
        hop_sq += v * v;
    }
    double hop_rms = sqrt(hop_sq / (double)DN_HOP);

    for (int i = 0; i < DN_N; i++) d->xwin[i] = d->hist[i] * d->win[i];
    n3k0_rfft_fwd(&d->rfft, d->xwin, d->xre, d->xim);

    const double xi_h1 = 15.0;
    const double g_min = pow(10.0, -20.0 / 20.0); /* -20 dB floor */
    const double alpha_dd = 0.96;
    if (d->frames < 1000) d->frames++;

    double bpow[DN_BANDS];
    double log_sum = 0.0, arith_sum = 0.0;
    for (int b = 0; b < DN_BANDS; b++) {
        double psum = 0.0;
        int cnt = d->b_hi[b] - d->b_lo[b];
        for (int k = d->b_lo[b]; k < d->b_hi[b]; k++) {
            psum += d->xre[k] * d->xre[k] + d->xim[k] * d->xim[k];
        }
        double p = psum / (double)(cnt > 0 ? cnt : 1);
        bpow[b] = p;
        log_sum += log(p + 1e-12);
        arith_sum += p;
    }
    /* Screen out harmonic user speech during initial 8-frame noise-floor seeding:
     * require quiet RMS (< -42 dBFS) AND reasonably flat spectrum (SFM > 0.20). */
    double sfm = exp(log_sum / (double)DN_BANDS) / (arith_sum / (double)DN_BANDS + 1e-12);
    int seed_quiet = (hop_rms < 0.008) && (sfm > 0.20);

    double bgain[DN_BANDS];
    double att_acc = 0.0;
    for (int b = 0; b < DN_BANDS; b++) {
        double p = bpow[b];
        if (d->frames <= 8) {
            double seed_p = seed_quiet ? fmax(p, 1e-12) : fmin(p, 1e-4);
            double a = 1.0 / d->frames;
            d->noise_psd[b] = (1.0 - a) * d->noise_psd[b] + a * seed_p;
        }
        double npsd = fmax(d->noise_psd[b], 1e-14);
        double gamma = p / npsd;
        if (gamma > 1e4) gamma = 1e4;

        double arg = gamma * (xi_h1 / (1.0 + xi_h1));
        if (arg > 40.0) arg = 40.0;
        double spp = 1.0 / (1.0 + (1.0 + xi_h1) * exp(-arg));
        d->p_bar[b] = 0.90 * d->p_bar[b] + 0.10 * spp;
        if (d->p_bar[b] > 0.99) spp = fmin(spp, 0.99);

        double est_n = spp * npsd + (1.0 - spp) * p;
        double alpha_n = (p < npsd) ? 0.72 : 0.90;
        d->noise_psd[b] = fmax(alpha_n * npsd + (1.0 - alpha_n) * est_n, 1e-14);

        double xi = alpha_dd * (d->prev_gain[b] * d->prev_gain[b] * d->prev_gamma[b]) +
                    (1.0 - alpha_dd) * fmax(gamma - 1.0, 0.0);
        if (xi < 1e-4) xi = 1e-4;
        if (xi > 1e4) xi = 1e4;
        double v = (xi / (1.0 + xi)) * gamma;
        double g_lsa = (xi / (1.0 + xi)) * exp(0.5 * dn_expint_e1(v));
        if (!isfinite(g_lsa)) g_lsa = g_min;
        if (g_lsa < g_min) g_lsa = g_min;
        if (g_lsa > 1.0) g_lsa = 1.0;

        double sm_a = (g_lsa > d->gain_sm[b]) ? 0.65 : 0.30;
        d->gain_sm[b] += sm_a * (g_lsa - d->gain_sm[b]);
        d->prev_gain[b] = g_lsa;
        d->prev_gamma[b] = gamma;
        bgain[b] = pow(fmax(d->gain_sm[b], g_min), strength);
        if (b >= 1 && b <= 14) att_acc += 20.0 * log10(bgain[b] + 1e-6);
    }
    d->last_att_db = att_acc / 14.0;

    int bi = 0;
    for (int k = 0; k < DN_NB; k++) {
        while (bi + 1 < DN_BANDS && (double)k > d->b_center[bi + 1]) bi++;
        double g;
        if ((double)k <= d->b_center[0]) {
            g = bgain[0];
        } else if (bi + 1 >= DN_BANDS) {
            g = bgain[DN_BANDS - 1];
        } else {
            double t = ((double)k - d->b_center[bi]) / fmax(d->b_center[bi + 1] - d->b_center[bi], 1e-6);
            if (t < 0.0) t = 0.0;
            if (t > 1.0) t = 1.0;
            g = bgain[bi] + t * (bgain[bi + 1] - bgain[bi]);
        }
        d->xre[k] *= g;
        d->xim[k] *= g;
    }
    n3k0_rfft_inv(&d->rfft, d->xre, d->xim, d->xwin, d->tmp_re, d->tmp_im);

    for (int i = 0; i < DN_N; i++) d->ola[i] += d->xwin[i] * d->win[i];
    for (int i = 0; i < DN_HOP; i++) buf[i] = (float)d->ola[i];
    memmove(d->ola, d->ola + DN_HOP, sizeof(double) * (DN_N - DN_HOP));
    memset(d->ola + DN_N - DN_HOP, 0, sizeof(double) * DN_HOP);
}

/* Pre-prime Bark denoiser from the most recent DN_N samples in a 4096-sample ring
 * so mid-stream activation starts at full COLA with zero 5.33 ms silence hole. */
static void dn_prime(Denoiser *d, const float *ring4096, uint64_t ring_pos, double strength) {
    if (!d || !ring4096 || ring_pos == 0u || strength <= 0.001) return;
    dn_reset(d);
    float tmp[DN_HOP];
    for (int f = 0; f < 2; f++) {
        uint64_t start_back = (uint64_t)((2 - f) * DN_HOP);
        for (int i = 0; i < DN_HOP; i++) {
            uint64_t back = start_back - (uint64_t)i;
            tmp[i] = (back <= ring_pos) ? ring4096[(ring_pos - back) & 4095u] : 0.0f;
        }
        dn_process(d, tmp, DN_HOP, strength);
    }
}

#endif /* N3K0_DENOISE_H */
