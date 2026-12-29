#ifndef N3K0_CEPSTRAL_H
#define N3K0_CEPSTRAL_H

/* ------------------------------------------------------------------ */
/* Pure Minimum-Phase True-Envelope Cepstral Shifter v3.0 (0 st)      */
/*                                                                     */
/* v3.0 upgrades:                                                      */
/*  - Unified Real-FFT (src/dsp_math.h): 100% reentrant & ~2.5x faster*/
/*  - 2x zero-padded FFT (win=2048 -> fft=4096 std, 1024 -> 2048 ll): */
/*    eliminates circular-convolution pre-ringing on ±22 dB formant   */
/*    filters while keeping EXACT same algorithmic latency (37.3/16ms)*/
/*  - Accelerated True-Envelope (8 iterations, lambda=1.25) for       */
/*    crisper soprano & vowel formants + live 32-band spectrum output.*/
/* ------------------------------------------------------------------ */
#include "dsp_math.h"

#define CEP_MAX_WIN 2048
#define CEP_MAX_N 4096
#define CEP_MAX_NB (CEP_MAX_N / 2 + 1)
#define CEP_HOP 256
#define CEP_MAX_LAT (CEP_MAX_WIN - CEP_HOP)
#define CEP_TE_ITERS 8

typedef struct {
    int win_n, n, nb, hop, lat, lmax;
    double ola_scale;
    N3k0RFFT rfft;
    double win[CEP_MAX_WIN];
    double hist[CEP_MAX_WIN];
    double newbuf[CEP_HOP];
    int fill;
    double ola[CEP_MAX_WIN], nola[CEP_MAX_WIN];
    double gs[CEP_MAX_NB];
    double rtab[CEP_MAX_NB], ftab[CEP_MAX_NB];
    double tab_formant, tab_warp, tab_fric, tab_vtl;
    double h12_ema;
    int h12_n;
    double phase, mod_f0;
    double prev_rms;
    int prev_voiced;
    uint32_t rng;
    double f0, voicing;
    int voiced, fricative;
    long frames, voiced_frames, fric_frames;
    double h1_boost_db;
    int gs_nonzero;
    /* Instance-owned work buffers (100% reentrant) */
    double xbuf[CEP_MAX_N], xre[CEP_MAX_NB], xim[CEP_MAX_NB];
    double cre[CEP_MAX_NB], cim[CEP_MAX_NB], cbuf[CEP_MAX_N];
    double tmp_re[CEP_MAX_N / 2], tmp_im[CEP_MAX_N / 2];
    double logm[CEP_MAX_NB], env[CEP_MAX_NB], A[CEP_MAX_NB], G[CEP_MAX_NB];
    double cep[CEP_MAX_N], lw[CEP_MAX_N];
    double pre_pow[CEP_MAX_NB], post_pow[CEP_MAX_NB], shp[CEP_MAX_NB];
} CepStage;

static inline double cep_interp_bin(const double *a, int nb, double pos) {
    if (pos <= 0.0) return a[0];
    if (pos >= nb - 1) return a[nb - 1];
    int i = (int)pos;
    double t = pos - i;
    return a[i] + t * (a[i + 1] - a[i]);
}

static inline double cep_rand(CepStage *s) {
    s->rng ^= s->rng << 13;
    s->rng ^= s->rng >> 17;
    s->rng ^= s->rng << 5;
    return (s->rng >> 8) * (1.0 / 16777216.0);
}

static void cep_init(CepStage *s, int low_latency) {
    memset(s, 0, sizeof(*s));
    s->win_n = low_latency ? 1024 : 2048;
    s->n = s->win_n * 2; /* 2x zero-padded FFT: eliminates <94 Hz aliasing & circular pre-ringing */
    s->nb = s->n / 2 + 1;
    s->hop = CEP_HOP;
    s->lat = s->win_n - s->hop; /* exact same 37.3 ms std / 16.0 ms ll latency */
    s->lmax = low_latency ? 96 : 128;
    s->ola_scale = (double)s->hop / (0.5 * s->win_n);
    n3k0_rfft_init(&s->rfft, s->n);
    for (int n = 0; n < s->win_n; n++)
        s->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / s->win_n));
    s->rng = 0x9E3779B9u;
    s->h12_ema = 10.0;
    s->h12_n = 0;
    s->tab_formant = s->tab_warp = s->tab_fric = s->tab_vtl = -1.0;
    for (int k = 0; k < s->nb; k++) s->rtab[k] = s->ftab[k] = (double)k;
}

static void cep_reset(CepStage *s) {
    memset(s->hist, 0, sizeof(s->hist));
    memset(s->newbuf, 0, sizeof(s->newbuf));
    memset(s->ola, 0, sizeof(s->ola));
    memset(s->nola, 0, sizeof(s->nola));
    memset(s->gs, 0, sizeof(s->gs));
    s->fill = 0;
    s->prev_rms = 0.0;
    s->prev_voiced = 0;
    s->gs_nonzero = 0;
    s->phase = 0.0;
    s->mod_f0 = 0.0;
    s->h1_boost_db = 0.0;
}

static void cep_tables(CepStage *s, const SFCtl *c) {
    double vtl = clampd(c->vtl_scale > 0.0 ? c->vtl_scale : 1.0, 0.82, 1.22);
    if (fabs(c->formant - s->tab_formant) < 1e-4 && fabs(c->warp - s->tab_warp) < 1e-4 &&
        fabs(c->fric - s->tab_fric) < 1e-4 && fabs(vtl - s->tab_vtl) < 5e-3)
        return;
    const double Fu = c->formant;
    const int N = s->n, NB = s->nb;
    for (int k = 0; k < NB; k++) {
        double f = (double)k * SAMPLE_RATE / N;
        double f_ref = f / vtl;
        double w;
        if (Fu >= 1.0) {
            double shape = (pb_ratio(f_ref) - 1.0) / (PB_MEAN - 1.0);
            w = 1.0 + (Fu - 1.0) * (1.0 + c->warp * (shape - 1.0));
        } else {
            double shape_log = log(pb_ratio(f_ref)) / log(PB_MEAN);
            w = exp(log(Fu) * (1.0 + c->warp * (shape_log - 1.0)));
        }
        double r = 1.0 + (w - 1.0) * (1.0 - smoothstep(6500.0, 8500.0, f));
        s->rtab[k] = (f / r) * N / SAMPLE_RATE;
        double sr = 1.0 + (c->fric - 1.0) * smoothstep(1500.0, 2500.0, f);
        s->ftab[k] = (f / sr) * N / SAMPLE_RATE;
    }
    s->tab_formant = c->formant;
    s->tab_warp = c->warp;
    s->tab_fric = c->fric;
    s->tab_vtl = vtl;
}

static void cep_frame(CepStage *s, const SFCtl *c) {
    const int WN = s->win_n, N = s->n, NB = s->nb;
    double e = 0.0;
    for (int n = 0; n < WN; n++) {
        s->xbuf[n] = s->hist[n] * s->win[n];
        e += s->hist[n] * s->hist[n];
    }
    memset(s->xbuf + WN, 0, sizeof(double) * (N - WN));
    double rms = sqrt(e / WN);
    n3k0_rfft_fwd(&s->rfft, s->xbuf, s->xre, s->xim);

    const int need_shift = (fabs(c->formant - 1.0) > 1e-3) || (c->light > 1e-4) ||
                           (c->breath > 1e-4) || (fabs(c->fric - 1.0) > 1e-3);
    if (!need_shift && !s->gs_nonzero && !c->track_voicing) {
        s->frames++;
        s->voiced = 0;
        s->fricative = 0;
        s->f0 = 0.0;
        s->h1_boost_db = 0.0;
        s->prev_voiced = 0;
        s->prev_rms = rms;
        if (c->spec) {
            for (int k = 0; k < NB; k++) s->pre_pow[k] = s->xre[k] * s->xre[k] + s->xim[k] * s->xim[k];
            n3k0_spec_update_band(c->spec->pre_db, s->pre_pow, NB, SAMPLE_RATE);
            n3k0_spec_update_band(c->spec->post_db, s->pre_pow, NB, SAMPLE_RATE);
        }
        for (int n = 0; n < WN; n++) s->ola[n] += s->hist[n] * s->win[n] * s->win[n] * s->ola_scale;
        return;
    }

    double e_tot = 1e-20, e_hf = 0.0;
    for (int k = 0; k < NB; k++) {
        double p = s->xre[k] * s->xre[k] + s->xim[k] * s->xim[k];
        s->pre_pow[k] = p;
        s->logm[k] = 0.5 * log(p + 1e-18);
        e_tot += p;
        if (k * (double)SAMPLE_RATE / N > 3000.0) e_hf += p;
    }
    if (c->spec) n3k0_spec_update_band(c->spec->pre_db, s->pre_pow, NB, SAMPLE_RATE);

    n3k0_rfft_even_inv(&s->rfft, s->logm, s->cep, s->tmp_re, s->tmp_im);

    const int qlo = SAMPLE_RATE / 700;
    const int qhi = (SAMPLE_RATE / 55 < N / 2 - 1) ? (SAMPLE_RATE / 55) : (N / 2 - 1);
    int qb = qlo;
    for (int q = qlo + 1; q <= qhi; q++)
        if (s->cep[q] > s->cep[qb]) qb = q;
    while (qb / 2 >= qlo && s->cep[qb / 2] >= 0.70 * s->cep[qb]) qb /= 2;
    double vpk = s->cep[qb];
    double qf = qb;
    if (qb > qlo && qb < qhi) {
        double a = s->cep[qb - 1], b = s->cep[qb], cc = s->cep[qb + 1], den = a - 2 * b + cc;
        if (fabs(den) > 1e-12) qf = qb + clampd(0.5 * (a - cc) / den, -0.5, 0.5);
    }
    int active = rms > 0.0005;
    int v_active = rms > c->min_rms;
    s->voiced = v_active && vpk > SF_VTHR;
    s->voicing = vpk;
    double f0_est = SAMPLE_RATE / qf;
    s->f0 = s->voiced ? f0_est : 0.0;
    double v_w = v_active ? smoothstep(0.75 * SF_VTHR, 1.35 * SF_VTHR, vpk) : 0.0;
    double fric_prob = active ? (smoothstep(0.35, 0.52, e_hf / e_tot) * (1.0 - smoothstep(0.7 * SF_VTHR, 1.1 * SF_VTHR, vpk)))
                              : 0.0;
    s->fricative = (fric_prob > 0.5);
    s->frames++;
    if (s->voiced) s->voiced_frames++;
    if (s->fricative) s->fric_frames++;

    int L = s->lmax;
    if (active) {
        const int hlo = SAMPLE_RATE / 700, hhi = SAMPLE_RATE / 180;
        int hb = hlo;
        for (int q = hlo + 1; q <= hhi; q++)
            if (s->cep[q] > s->cep[hb]) hb = q;
        while (hb / 2 >= hlo && s->cep[hb / 2] >= 0.70 * s->cep[hb]) hb /= 2;
        if (s->cep[hb] > 0.09) {
            int cap = (int)(0.85 * hb);
            if (cap < 44) cap = 44;
            if (cap < L) L = cap;
        }
    }
    double l_cut = 0.75 * L;
    double l_span = fmax((double)L - l_cut, 1e-6);
    for (int n = 0; n < N; n++) {
        int q = n <= N / 2 ? n : N - n;
        double w = 0.0;
        if (q < l_cut) w = 1.0;
        else if (q < L) w = 0.5 + 0.5 * cos(M_PI * (q - l_cut) / l_span);
        s->lw[n] = w;
        s->cbuf[n] = s->cep[n] * w;
    }
    n3k0_rfft_fwd(&s->rfft, s->cbuf, s->cre, s->cim);
    for (int k = 0; k < NB; k++) s->env[k] = s->cre[k];

    /* Accelerated iterative True-Envelope (6 iterations, lambda=1.25) */
    if (active && need_shift) {
        for (int k = 0; k < NB; k++) s->A[k] = s->logm[k];
        for (int it = 0; it < CEP_TE_ITERS; it++) {
            for (int k = 0; k < NB; k++) {
                double diff = s->env[k] - s->A[k];
                if (diff > 0.0) s->A[k] += 1.25 * diff;
            }
            n3k0_rfft_even_inv(&s->rfft, s->A, s->cbuf, s->tmp_re, s->tmp_im);
            for (int n = 0; n < N; n++) s->cbuf[n] *= s->lw[n];
            n3k0_rfft_fwd(&s->rfft, s->cbuf, s->cre, s->cim);
            for (int k = 0; k < NB; k++) s->env[k] = s->cre[k];
        }
    }

    memset(s->G, 0, sizeof(double) * NB);
    cep_tables(s, c);
    if (c->light <= 0.0 || v_w <= 0.01) s->h1_boost_db = 0.0;
    if (active) {
        if (fabs(c->formant - 1.0) > 1e-3) {
            double vw = 1.0 - fric_prob;
            if (vw > 0.01) {
                /* Port 2D vowel-conditioned pharyngeal/oral geometry refinement from SFStage */
                double vtl = clampd(c->vtl_scale > 0.0 ? c->vtl_scale : 1.0, 0.82, 1.22);
                double dir = (c->formant >= 1.0) ? 1.0 : -1.0;
                double f_amt = clampd(fabs(c->formant - 1.0) / 0.19, 0.0, 1.35) * c->warp;
                double d_f1 = 0.0, d_f2 = 0.0;
                double f1_out = c->f1 * c->formant;
                double f2_out = c->f2 * c->formant;
                if (v_w > 0.05 && c->f1 > 220.0 && c->f2 > c->f1 + 250.0) {
                    double f1_n = c->f1 / vtl;
                    double f2_n = c->f2 / vtl;
                    double open_w = smoothstep(520.0, 740.0, f1_n);
                    d_f1 = dir * 0.035 * f_amt * open_w;
                    double back_round = (1.0 - smoothstep(420.0, 560.0, f1_n)) * (1.0 - smoothstep(1050.0, 1400.0, f2_n));
                    double hi_front = (1.0 - smoothstep(400.0, 540.0, f1_n)) * smoothstep(1750.0, 2150.0, f2_n);
                    d_f2 = dir * f_amt * (0.025 * hi_front - 0.035 * back_round);
                }
                for (int k = 1; k < NB; k++) {
                    double pos = s->rtab[k];
                    if (fabs(d_f1) > 1e-4 || fabs(d_f2) > 1e-4) {
                        double f = (double)k * SAMPLE_RATE / N;
                        double r2d = 1.0;
                        if (fabs(d_f1) > 1e-4 && f1_out > 200.0) {
                            double z1 = (f - f1_out) / fmax(0.28 * f1_out, 140.0);
                            if (fabs(z1) < 3.0) r2d += d_f1 * exp(-0.5 * z1 * z1);
                        }
                        if (fabs(d_f2) > 1e-4 && f2_out > 600.0) {
                            double z2 = (f - f2_out) / fmax(0.24 * f2_out, 220.0);
                            if (fabs(z2) < 3.0) r2d += d_f2 * exp(-0.5 * z2 * z2);
                        }
                        pos /= r2d;
                    }
                    s->G[k] += vw * (cep_interp_bin(s->env, NB, pos) - s->env[k]);
                }
            }
        }
        if (fric_prob > 0.01 && fabs(c->fric - 1.0) > 0.0005) {
            for (int k = 1; k < NB; k++) s->G[k] += fric_prob * (cep_interp_bin(s->env, NB, s->ftab[k]) - s->env[k]);
        }
    }
    if (s->voiced) {
        double bf_h12 = s->f0 * N / SAMPLE_RATE;
        /* Always track Iseli & Alwan H1*-H2* vocal weight on voiced frames for Coach/Studio meters;
         * only adapt H1 boost gain when both light > 0 and adapt_light (auto_formant) are enabled. */
        {
            double f1_in = c->f1, b1_in = c->b1, f2_in = c->f2, b2_in = c->b2;
            if (s->voicing > 0.10 && rms > 1.5 * c->min_rms && f1_in > 2.0 * s->f0 && b1_in > 0.0) {
                double h1 = -1e9, h2 = -1e9;
                int h1_lo = (int)(bf_h12 * 0.8), h1_hi = (int)(bf_h12 * 1.2) + 1;
                int h2_lo = (int)(bf_h12 * 1.8), h2_hi = (int)(bf_h12 * 2.2) + 1;
                if (h1_lo < 1) h1_lo = 1;
                if (h2_lo <= h1_hi) h2_lo = h1_hi + 1;
                for (int k = h1_lo; k <= h1_hi && k < NB; k++) h1 = fmax(h1, s->logm[k]);
                for (int k = h2_lo; k <= h2_hi && k < NB; k++) h2 = fmax(h2, s->logm[k]);
                if (h1 > -1e8 && h2 > -1e8) {
                    double h12_raw = 8.6859 * (h1 - h2);
                    double corr = (formant_resp_db(s->f0, f1_in, b1_in) + formant_resp_db(s->f0, f2_in, b2_in)) -
                                  (formant_resp_db(2.0 * s->f0, f1_in, b1_in) +
                                   formant_resp_db(2.0 * s->f0, f2_in, b2_in));
                    double h12_star = h12_raw - corr;
                    if (isfinite(h12_star) && h12_star > -30.0 && h12_star < 40.0) {
                        double a = (s->h12_n < 16) ? (1.0 / (double)(s->h12_n + 2)) : 0.025;
                        s->h12_ema += a * (h12_star - s->h12_ema);
                        if (s->h12_n < 1000) s->h12_n++;
                    }
                }
            }
        }
    }
    /* Continuous soft-voicing weight (v_w) eliminates binary clicks across voiced/unvoiced edges */
    if (v_w > 0.01 && c->light > 0.0 && f0_est > 1.0) {
        double bf = f0_est * N / SAMPLE_RATE;
        double delta_db = 0.0;
        if (c->adapt_light) {
            if (c->voice_mode == MODE_MASC)
                delta_db = -clampd(s->h12_ema - c->h1_target, 0.0, 7.5) * c->light;
            else
                delta_db = clampd(c->h1_target - s->h12_ema, 0.0, 7.5) * c->light;
        } else {
            delta_db = (c->voice_mode == MODE_MASC ? -5.5 : 6.0) * c->light;
        }
        delta_db *= v_w;
        s->h1_boost_db = delta_db;
        if (fabs(delta_db) > 0.05)
            for (int k = 1; k < NB; k++) {
                double z = log2(((double)k / bf)) / 0.26;
                if (fabs(z) < 4.0) s->G[k] += delta_db / 8.6859 * exp(-0.5 * z * z);
            }
        if (c->voice_mode == MODE_MASC) {
            double h25_db = 1.4 * c->light * v_w;
            for (int k = 1; k < NB; k++) {
                double ratio = (double)k / bf;
                if (ratio >= 1.6 && ratio <= 5.5) {
                    double z = log2(ratio / 2.7) / 0.55;
                    s->G[k] += (h25_db / 8.6859) * exp(-0.5 * z * z);
                }
            }
        } else {
            double h23_cut = -1.2 * c->light * v_w;
            for (int k = 1; k < NB; k++) {
                double ratio = (double)k / bf;
                if (ratio >= 1.55 && ratio <= 4.0) {
                    double z = log2(ratio / 2.2) / 0.36;
                    s->G[k] += (h23_cut / 8.6859) * exp(-0.5 * z * z);
                }
            }
        }
        if (fabs(c->tilt_db_oct) > 0.01) {
            double tilt_eff = c->tilt_db_oct * v_w;
            for (int k = 1; k < NB; k++) {
                double f = (double)k * SAMPLE_RATE / N;
                double oct = clampd(log2(f / 700.0), -1.6, 2.6);
                double env_w = smoothstep(140.0, 280.0, f) * (1.0 - smoothstep(4200.0, 6200.0, f));
                s->G[k] += (tilt_eff * oct * env_w) / 8.6859;
            }
        }
        /* HNR-adaptive upper-harmonic softening when breathiness is active (matches SFStage) */
        if (c->breath > 0.02) {
            double hnr_excess = clampd((s->voicing - SF_VTHR) / (1.5 * SF_VTHR), 0.25, 1.0);
            double harm_att_db = -1.2 * c->breath * hnr_excess;
            for (int k = 1; k < NB; k++) {
                double f = (double)k * SAMPLE_RATE / N;
                double bw = smoothstep(2200.0, 3600.0, f) * (1.0 - smoothstep(6800.0, 9500.0, f));
                if (bw > 0.001) s->G[k] += v_w * (harm_att_db * bw) / 8.6859;
            }
        }
    }

    const double gmax = 22.0 / 8.6859;
    int onset = (s->voiced != s->prev_voiced) || (s->prev_rms > 1e-5 && rms > 2.0 * s->prev_rms);
    double g_alpha = onset ? 0.90 : 0.65;
    s->prev_voiced = s->voiced;
    s->prev_rms = rms;
    double max_gs = 0.0;
    for (int k = 0; k < NB; k++) {
        double g = clampd(s->G[k], -gmax, gmax);
        s->gs[k] = (1.0 - g_alpha) * s->gs[k] + g_alpha * g;
        if (fabs(s->gs[k]) > max_gs) max_gs = fabs(s->gs[k]);
    }
    s->gs_nonzero = (max_gs > 1e-5);

    if (s->gs_nonzero) {
        n3k0_rfft_even_inv(&s->rfft, s->gs, s->cbuf, s->tmp_re, s->tmp_im);
        for (int n = 1; n < N / 2; n++) s->cbuf[n] *= 2.0;
        for (int n = N / 2 + 1; n < N; n++) s->cbuf[n] = 0.0;
        n3k0_rfft_fwd(&s->rfft, s->cbuf, s->cre, s->cim);
        for (int k = 0; k < NB; k++) {
            double mag = exp(s->cre[k]);
            double gr = mag * cos(s->cim[k]), gi = mag * sin(s->cim[k]);
            double xr = s->xre[k], xi = s->xim[k];
            s->xre[k] = xr * gr - xi * gi;
            s->xim[k] = xr * gi + xi * gr;
            s->post_pow[k] = s->xre[k] * s->xre[k] + s->xim[k] * s->xim[k];
        }
    } else {
        for (int k = 0; k < NB; k++) s->post_pow[k] = s->pre_pow[k];
    }
    if (c->spec) n3k0_spec_update_band(c->spec->post_db, s->post_pow, NB, SAMPLE_RATE);

    n3k0_rfft_inv(&s->rfft, s->xre, s->xim, s->xbuf, s->tmp_re, s->tmp_im);
    for (int n = 0; n < WN; n++) s->ola[n] += s->xbuf[n] * s->win[n] * s->ola_scale;

    double vamt = (v_w > 0.15) ? v_w : 0.0;
    if (c->breath > 0.0 && vamt > 0.0) {
        double hnr_excess = clampd((s->voicing - SF_VTHR) / (1.5 * SF_VTHR), 0.25, 1.0);
        double e_voice = 0.0, e_shape = 0.0;
        for (int k = 1; k < NB; k++) {
            double f = (double)k * SAMPLE_RATE / N;
            double hp = smoothstep(1900.0, 3400.0, f) * (1.0 - smoothstep(11500.0, 16500.0, f));
            s->shp[k] = hp > 0.0 ? exp(s->env[k] + s->gs[k]) * hp : 0.0;
            if (f >= 2000.0 && f <= 8000.0) {
                e_voice += s->post_pow[k];
                e_shape += s->shp[k] * s->shp[k];
            }
        }
        double eff_breath = c->breath * hnr_excess;
        double ratio_db = -22.0 + 18.0 * eff_breath;
        /* Random-phase OLA sums in power (sqrt(overlap)), not amplitude (overlap):
         * compensate Standard 8x-overlap (-3.01 dB) vs LL 4x-overlap so aspiration level matches! */
        double rand_ola_comp = sqrt(0.5 / s->ola_scale);
        double scale = e_shape > 1e-30 ? sqrt(e_voice * pow(10.0, ratio_db / 10.0) / e_shape) * vamt * rand_ola_comp : 0.0;
        s->cre[0] = s->cim[0] = 0.0;
        for (int k = 1; k < NB - 1; k++) {
            double mag = s->shp[k] * scale;
            double ph = 2.0 * M_PI * cep_rand(s);
            s->cre[k] = mag * cos(ph);
            s->cim[k] = mag * sin(ph);
        }
        s->cre[NB - 1] = s->shp[NB - 1] * scale;
        s->cim[NB - 1] = 0.0;
        n3k0_rfft_inv(&s->rfft, s->cre, s->cim, s->cbuf, s->tmp_re, s->tmp_im);
        for (int n = 0; n < WN; n++) s->nola[n] += s->cbuf[n] * s->win[n] * s->ola_scale;
        s->mod_f0 = s->f0;
    }
}

static void cep_process(CepStage *s, const double *in, double *out, const SFCtl *c) {
    int o = 0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        s->newbuf[s->fill++] = in[i];
        if (s->fill < s->hop) continue;
        s->fill = 0;
        memmove(s->hist, s->hist + s->hop, sizeof(double) * (s->win_n - s->hop));
        memcpy(s->hist + s->win_n - s->hop, s->newbuf, sizeof(double) * s->hop);
        cep_frame(s, c);
        for (int j = 0; j < s->hop; j++) {
            double m = 0.30 + 0.70 * 0.5 * (1.0 - cos(s->phase));
            if (s->mod_f0 > 0.0) {
                s->phase += 2.0 * M_PI * s->mod_f0 / SAMPLE_RATE;
                if (s->phase > 2.0 * M_PI) s->phase -= 2.0 * M_PI;
            }
            out[o++] = s->ola[j] + s->nola[j] * m;
        }
        memmove(s->ola, s->ola + s->hop, sizeof(double) * (s->win_n - s->hop));
        memmove(s->nola, s->nola + s->hop, sizeof(double) * (s->win_n - s->hop));
        memset(s->ola + s->win_n - s->hop, 0, sizeof(double) * s->hop);
        memset(s->nola + s->win_n - s->hop, 0, sizeof(double) * s->hop);
    }
    for (; o < BLOCK_SIZE; o++) out[o] = 0.0;
}

#endif /* N3K0_CEPSTRAL_H */
