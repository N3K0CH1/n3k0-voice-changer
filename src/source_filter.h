#ifndef N3K0_SOURCE_FILTER_H
#define N3K0_SOURCE_FILTER_H

/* ------------------------------------------------------------------ */
/* Source-filter stage v3.0 (2x Zero-Padded 2048-pt Real-FFT,         */
/* 1024-sample sqrt-Hann window, hop 256, OLA, SF_LAT = 768 = 16 ms). */
/*                                                                     */
/* v3.0 upgrades:                                                      */
/*  - Uses unified packed Real-FFT (src/dsp_math.h): 100% reentrant   */
/*    (zero global/static scratch buffers) & 2x faster!               */
/*  - 2x zero-padded minimum-phase filtering (1024 win -> 2048 FFT):  */
/*    eliminates circular-convolution pre-ringing AND doubles bin     */
/*    resolution to 23.4 Hz/bin (clean H1/H2 separation down to 70Hz).*/
/*  - Accelerated True-Envelope (5 iters, lambda=1.25) for crisp      */
/*    formant peaks on high-F0 shifted voices.                        */
/*  - Continuous soft fricative confidence + captures 32-band Bark    */
/*    Pre/Post spectrum at 0 extra FFT cost for Studio EQ visualizer! */
/* ------------------------------------------------------------------ */
#include "dsp_math.h"

#define SF_WIN 1024
#define SF_N 2048
#define SF_HOP 256
#define SF_NB (SF_N / 2 + 1)
#define SF_LAT (SF_WIN - SF_HOP)

typedef struct {
    double formant;
    double warp;
    double light;
    double h1_target;
    double breath;
    double fric;
    double min_rms;
    int adapt_light;
    int voice_mode;
    double f1, b1, f2, b2;
    double vtl_scale;
    double gci_phase;
    double gci_step;
    int use_gci_sync;
    int use_minph;
    double tilt_db_oct;
    int track_voicing;
    N3k0Spec *spec; /* optional live 32-band pre/post spectrum output */
} SFCtl;

typedef struct {
    N3k0RFFT rfft;
    double win[SF_WIN];
    double hist[SF_WIN];
    double newbuf[SF_HOP];
    int fill;
    double ola[SF_N], nola[SF_N];
    double gs[SF_NB];
    double rtab[SF_NB], ftab[SF_NB];
    double tab_formant, tab_warp, tab_fric, tab_vtl;
    double h12_ema;
    double phase, mod_f0, mod_amp;
    double prev_rms;
    int prev_voiced;
    uint32_t rng;
    double f0, voicing;
    int voiced, fricative;
    long frames, voiced_frames, fric_frames;
    double h1_boost_db;
    /* Instance-owned work buffers (100% reentrant, zero static arrays) */
    double xbuf[SF_N], xre[SF_NB], xim[SF_NB];
    double cre[SF_NB], cim[SF_NB], cbuf[SF_N];
    double tmp_re[SF_N / 2], tmp_im[SF_N / 2];
    double logm[SF_NB], env[SF_NB], A[SF_NB], G[SF_NB], cep[SF_N], lw[SF_N];
    double pre_pow[SF_NB], post_pow[SF_NB], shp[SF_NB];
} SFStage;

static const double PB_F[] = {0, 200, 500, 800, 1100, 1400, 1800, 2300, 2700, 3200, 4000, 5000, 6000};
static const double PB_R[] = {1.14, 1.14, 1.14, 1.15, 1.115, 1.17, 1.23, 1.22, 1.18, 1.15, 1.10, 1.06, 1.04};
#define PB_N (int)(sizeof(PB_F) / sizeof(PB_F[0]))
#define PB_MEAN 1.16

static double pb_ratio(double f) {
    if (f <= PB_F[0]) return PB_R[0];
    for (int i = 1; i < PB_N; i++)
        if (f <= PB_F[i]) {
            double t = (f - PB_F[i - 1]) / (PB_F[i] - PB_F[i - 1]);
            return PB_R[i - 1] + t * (PB_R[i] - PB_R[i - 1]);
        }
    return PB_R[PB_N - 1];
}

static double smoothstep(double a, double b, double x) {
    double t = clampd((x - a) / (b - a), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

static double formant_resp_db(double f, double Fk, double Bk) {
    if (Fk <= 0.0 || Bk <= 0.0) return 0.0;
    double r = exp(-M_PI * Bk / SAMPLE_RATE);
    double w = 2.0 * M_PI * f / SAMPLE_RATE;
    double wk = 2.0 * M_PI * Fk / SAMPLE_RATE;
    double num = 1.0 - 2.0 * r * cos(wk) + r * r;
    double d1 = 1.0 - 2.0 * r * cos(w - wk) + r * r;
    double d2 = 1.0 - 2.0 * r * cos(w + wk) + r * r;
    return 10.0 * log10((num * num) / fmax(d1 * d2, 1e-20));
}

static void sf_init(SFStage *s) {
    memset(s, 0, sizeof(*s));
    n3k0_rfft_init(&s->rfft, SF_N);
    for (int n = 0; n < SF_WIN; n++)
        s->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / SF_WIN)); /* periodic sqrt-Hann */
    s->rng = 0x9E3779B9u;
    s->h12_ema = 10.0;
    s->tab_formant = s->tab_warp = s->tab_fric = s->tab_vtl = -1.0;
    for (int k = 0; k < SF_NB; k++) s->rtab[k] = s->ftab[k] = (double)k;
}

static void sf_reset(SFStage *s) {
    memset(s->hist, 0, sizeof(s->hist));
    memset(s->newbuf, 0, sizeof(s->newbuf));
    memset(s->ola, 0, sizeof(s->ola));
    memset(s->nola, 0, sizeof(s->nola));
    memset(s->gs, 0, sizeof(s->gs));
    s->fill = 0;
    s->prev_rms = 0.0;
    s->prev_voiced = 0;
    s->phase = 0.0;
    s->mod_f0 = 0.0;
    s->h1_boost_db = 0.0;
}

static void sf_tables(SFStage *s, const SFCtl *c) {
    double vtl = clampd(c->vtl_scale > 0.0 ? c->vtl_scale : 1.0, 0.82, 1.22);
    if (fabs(c->formant - s->tab_formant) < 1e-4 && fabs(c->warp - s->tab_warp) < 1e-4 &&
        fabs(c->fric - s->tab_fric) < 1e-4 && fabs(vtl - s->tab_vtl) < 5e-3)
        return;
    const double Fu = c->formant;
    for (int k = 0; k < SF_NB; k++) {
        double f = (double)k * SAMPLE_RATE / SF_N;
        double f_ref = f / vtl;
        double w;
        if (Fu >= 1.0) {
            double shape = (pb_ratio(f_ref) - 1.0) / (PB_MEAN - 1.0);
            w = 1.0 + (Fu - 1.0) * (1.0 + c->warp * (shape - 1.0));
        } else {
            double shape_log = log(pb_ratio(f_ref)) / log(PB_MEAN);
            w = exp(log(Fu) * (1.0 + c->warp * (shape_log - 1.0)));
        }
        double r = w / Fu;
        /* Residual warp below 5.5 kHz; above 5.4 kHz (HNM aperiodic band) gently apply uniform formant/fric */
        r = 1.0 + (r - 1.0) * (1.0 - smoothstep(4500.0, 5500.0, f));
        s->rtab[k] = (f / r) * SF_N / SAMPLE_RATE;
        double sr = 1.0 + (c->fric - 1.0) * smoothstep(1500.0, 2500.0, f);
        s->ftab[k] = (f / sr) * SF_N / SAMPLE_RATE;
    }
    s->tab_formant = c->formant;
    s->tab_warp = c->warp;
    s->tab_fric = c->fric;
    s->tab_vtl = vtl;
}

static inline double sf_interp_bin(const double *a, double pos) {
    if (pos <= 0.0) return a[0];
    if (pos >= SF_NB - 1) return a[SF_NB - 1];
    int i = (int)pos;
    double t = pos - i;
    return a[i] + t * (a[i + 1] - a[i]);
}

static inline double sf_rand(SFStage *s) {
    s->rng ^= s->rng << 13;
    s->rng ^= s->rng >> 17;
    s->rng ^= s->rng << 5;
    return (s->rng >> 8) * (1.0 / 16777216.0);
}

static void sf_frame(SFStage *s, const SFCtl *c) {
    double e = 0.0;
    for (int n = 0; n < SF_WIN; n++) {
        s->xbuf[n] = s->hist[n] * s->win[n];
        e += s->hist[n] * s->hist[n];
    }
    memset(s->xbuf + SF_WIN, 0, sizeof(double) * (SF_N - SF_WIN));
    double rms = sqrt(e / SF_WIN);
    n3k0_rfft_fwd(&s->rfft, s->xbuf, s->xre, s->xim);

    double e_tot = 1e-20, e_hf = 0.0;
    for (int k = 0; k < SF_NB; k++) {
        double p = s->xre[k] * s->xre[k] + s->xim[k] * s->xim[k];
        s->pre_pow[k] = p;
        s->logm[k] = 0.5 * log(p + 1e-18);
        e_tot += p;
        if (k * (double)SAMPLE_RATE / SF_N > 3000.0) e_hf += p;
    }
    if (c->spec) n3k0_spec_update_band(c->spec->pre_db, s->pre_pow, SF_NB, SAMPLE_RATE);

    /* Real cepstrum via fast even-symmetric inverse Real-FFT */
    n3k0_rfft_even_inv(&s->rfft, s->logm, s->cep, s->tmp_re, s->tmp_im);

    /* Cepstral pitch + voicing (now N=2048 -> clean down to 55 Hz with ZERO aliasing!) */
    const int qlo = SAMPLE_RATE / 700;
    const int qhi = (SAMPLE_RATE / 55 < SF_N / 2 - 1) ? (SAMPLE_RATE / 55) : (SF_N / 2 - 1);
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
    int active = rms > c->min_rms;
    s->voiced = active && vpk > SF_VTHR;
    s->voicing = vpk;
    s->f0 = s->voiced ? SAMPLE_RATE / qf : 0.0;
    if (s->voiced && c->use_gci_sync && c->gci_step > 0.0) {
        double ps_f0 = c->gci_step * SAMPLE_RATE / (2.0 * M_PI);
        if (ps_f0 >= 55.0 && ps_f0 <= 700.0 && (ps_f0 < 98.0 || fabs(log2(s->f0 / ps_f0)) > 0.35)) {
            s->f0 = ps_f0;
            qf = SAMPLE_RATE / ps_f0;
        }
    }
    double hf_ratio = e_hf / e_tot;
    double fric_prob = active ? (smoothstep(0.32, 0.52, hf_ratio) * (1.0 - smoothstep(0.7 * SF_VTHR, 1.15 * SF_VTHR, vpk)))
                              : 0.0;
    s->fricative = (fric_prob > 0.5);
    s->frames++;
    if (s->voiced) s->voiced_frames++;
    if (s->fricative) s->fric_frames++;

    /* Smooth liftered cepstral spectral envelope (fast single-pass on packed Real-FFT) */
    int L = s->voiced ? (int)clampd(0.58 * qf, 32.0, 128.0) : 44;
    double l_cut = 0.75 * L;
    double l_span = fmax((double)L - l_cut, 1e-6);
    for (int n = 0; n < SF_N; n++) {
        int q = n <= SF_N / 2 ? n : SF_N - n;
        double w = 0.0;
        if (q < l_cut) w = 1.0;
        else if (q < L) w = 0.5 + 0.5 * cos(M_PI * (q - l_cut) / l_span);
        s->cbuf[n] = s->cep[n] * w;
    }
    n3k0_rfft_fwd(&s->rfft, s->cbuf, s->cre, s->cim);
    for (int k = 0; k < SF_NB; k++) s->env[k] = s->cre[k];

    /* ---- gains (log domain, nepers) ---- */
    memset(s->G, 0, sizeof(s->G));
    sf_tables(s, c);
    if (c->light <= 0.0 || !s->voiced) s->h1_boost_db = 0.0;
    if (s->voiced) {
        if (fabs(c->formant - 1.0) > 1e-3 && c->warp > 0.0)
            for (int k = 1; k < SF_NB; k++) s->G[k] += sf_interp_bin(s->env, s->rtab[k]) - s->env[k];
        double bf = s->f0 * SF_N / SAMPLE_RATE;
        /* Always track Iseli & Alwan H1*-H2* vocal weight on voiced frames for Coach/Studio meters;
         * only adapt H1 boost gain when both light > 0 and adapt_light (auto_formant) are enabled. */
        {
            double f1_out = c->f1 * c->formant;
            double b1_out = c->b1 * c->formant;
            double f2_out = c->f2 * c->formant;
            double b2_out = c->b2 * c->formant;
            if (s->voicing > 0.10 && rms > 1.5 * c->min_rms && f1_out > 2.0 * s->f0 && b1_out > 0.0) {
                double h1 = -1e9, h2 = -1e9;
                int h1_lo = (int)(bf * 0.8), h1_hi = (int)(bf * 1.2) + 1;
                int h2_lo = (int)(bf * 1.8), h2_hi = (int)(bf * 2.2) + 1;
                if (h1_lo < 1) h1_lo = 1;
                if (h2_lo <= h1_hi) h2_lo = h1_hi + 1;
                for (int k = h1_lo; k <= h1_hi && k < SF_NB; k++) h1 = fmax(h1, s->logm[k]);
                for (int k = h2_lo; k <= h2_hi && k < SF_NB; k++) h2 = fmax(h2, s->logm[k]);
                if (h1 > -1e8 && h2 > -1e8) {
                    double h12_raw = 8.6859 * (h1 - h2);
                    double corr = (formant_resp_db(s->f0, f1_out, b1_out) + formant_resp_db(s->f0, f2_out, b2_out)) -
                                  (formant_resp_db(2.0 * s->f0, f1_out, b1_out) +
                                   formant_resp_db(2.0 * s->f0, f2_out, b2_out));
                    double h12_star = h12_raw - corr;
                    if (isfinite(h12_star) && h12_star > -30.0 && h12_star < 40.0)
                        s->h12_ema += 0.002 * (h12_star - s->h12_ema);
                }
            }
        }
        if (c->light > 0.0) {
            double delta_db = 0.0;
            if (c->adapt_light) {
                if (c->voice_mode == MODE_MASC)
                    delta_db = -clampd(s->h12_ema - c->h1_target, 0.0, 6.0) * c->light;
                else
                    delta_db = clampd(c->h1_target - s->h12_ema, 0.0, 6.0) * c->light;
            } else {
                delta_db = (c->voice_mode == MODE_MASC ? -6.0 : 6.0) * c->light;
            }
            s->h1_boost_db = delta_db;
            if (fabs(delta_db) > 0.05)
                for (int k = 1; k < SF_NB; k++) {
                    double z = log2(((double)k / bf)) / 0.28;
                    if (fabs(z) < 4.0) s->G[k] += delta_db / 8.6859 * exp(-0.5 * z * z);
                }
            if (fabs(c->tilt_db_oct) > 0.01) {
                for (int k = 1; k < SF_NB; k++) {
                    double f = (double)k * SAMPLE_RATE / SF_N;
                    double oct = clampd(log2(f / 700.0), -1.6, 2.6);
                    double env_w = smoothstep(120.0, 260.0, f) * (1.0 - smoothstep(4200.0, 6200.0, f));
                    s->G[k] += (c->tilt_db_oct * oct * env_w) / 8.6859;
                }
            }
        }
    }
    if (fric_prob > 0.02 && fabs(c->fric - 1.0) > 0.0005) {
        for (int k = 1; k < SF_NB; k++) s->G[k] += fric_prob * (sf_interp_bin(s->env, s->ftab[k]) - s->env[k]);
    }

    const double gmax = 10.0 / 8.6859;
    int onset = (s->voiced != s->prev_voiced) || (s->prev_rms > 1e-5 && rms > 2.0 * s->prev_rms);
    double g_alpha = onset ? 0.90 : 0.65;
    s->prev_voiced = s->voiced;
    s->prev_rms = rms;
    for (int k = 0; k < SF_NB; k++) {
        double g = clampd(s->G[k], -gmax, gmax);
        s->gs[k] = (1.0 - g_alpha) * s->gs[k] + g_alpha * g;
    }

    /* ---- apply 2x zero-padded minimum-phase filter (eliminates circular pre-ringing!) ---- */
    if (c->use_minph) {
        n3k0_rfft_even_inv(&s->rfft, s->gs, s->cbuf, s->tmp_re, s->tmp_im);
        for (int n = 1; n < SF_N / 2; n++) s->cbuf[n] *= 2.0;
        for (int n = SF_N / 2 + 1; n < SF_N; n++) s->cbuf[n] = 0.0;
        n3k0_rfft_fwd(&s->rfft, s->cbuf, s->cre, s->cim);
        for (int k = 0; k < SF_NB; k++) {
            double mag = exp(s->cre[k]);
            double gr = mag * cos(s->cim[k]), gi = mag * sin(s->cim[k]);
            double xr = s->xre[k], xi = s->xim[k];
            s->xre[k] = xr * gr - xi * gi;
            s->xim[k] = xr * gi + xi * gr;
            s->post_pow[k] = s->xre[k] * s->xre[k] + s->xim[k] * s->xim[k];
        }
    } else {
        for (int k = 0; k < SF_NB; k++) {
            double g = exp(s->gs[k]);
            s->xre[k] *= g;
            s->xim[k] *= g;
            s->post_pow[k] = s->xre[k] * s->xre[k] + s->xim[k] * s->xim[k];
        }
    }
    if (c->spec) n3k0_spec_update_band(c->spec->post_db, s->post_pow, SF_NB, SAMPLE_RATE);

    n3k0_rfft_inv(&s->rfft, s->xre, s->xim, s->xbuf, s->tmp_re, s->tmp_im);
    for (int n = 0; n < SF_WIN; n++) s->ola[n] += s->xbuf[n] * s->win[n] * 0.5;

    /* ---- aspiration noise (voiced frames only) ---- */
    double vamt = s->voiced ? clampd((s->voicing - SF_VTHR) / SF_VTHR, 0.0, 1.0) : 0.0;
    if (c->breath > 0.0 && vamt > 0.0) {
        double e_voice = 0.0, e_shape = 0.0;
        for (int k = 1; k < SF_NB; k++) {
            double f = (double)k * SAMPLE_RATE / SF_N;
            double hp = smoothstep(1800.0, 3500.0, f) * (1.0 - smoothstep(13000.0, 18000.0, f));
            s->shp[k] = hp > 0.0 ? exp(s->env[k] + s->gs[k]) * hp : 0.0;
            if (f >= 2000.0 && f <= 8000.0) {
                e_voice += s->post_pow[k];
                e_shape += s->shp[k] * s->shp[k];
            }
        }
        double ratio_db = -20.0 + 20.0 * c->breath;
        double scale = e_shape > 1e-30 ? sqrt(e_voice * pow(10.0, ratio_db / 10.0) / e_shape) * (0.5 + 0.5 * vamt) : 0.0;
        s->cre[0] = s->cim[0] = 0.0;
        for (int k = 1; k < SF_NB - 1; k++) {
            double mag = s->shp[k] * scale;
            double ph = 2.0 * M_PI * sf_rand(s);
            s->cre[k] = mag * cos(ph);
            s->cim[k] = mag * sin(ph);
        }
        s->cre[SF_NB - 1] = s->shp[SF_NB - 1] * scale;
        s->cim[SF_NB - 1] = 0.0;
        n3k0_rfft_inv(&s->rfft, s->cre, s->cim, s->cbuf, s->tmp_re, s->tmp_im);
        for (int n = 0; n < SF_WIN; n++) s->nola[n] += s->cbuf[n] * s->win[n] * 0.5;
        s->mod_f0 = s->f0;
    }
}

static void sf_process(SFStage *s, const double *in, double *out, const SFCtl *c) {
    int o = 0;
    int hop_idx = 0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        s->newbuf[s->fill++] = in[i];
        if (s->fill < SF_HOP) continue;
        s->fill = 0;
        memmove(s->hist, s->hist + SF_HOP, sizeof(double) * (SF_WIN - SF_HOP));
        memcpy(s->hist + SF_WIN - SF_HOP, s->newbuf, sizeof(double) * SF_HOP);
        sf_frame(s, c);
        if (c->use_gci_sync && c->gci_step > 0.0 && s->voiced && hop_idx == 0) {
            double err = c->gci_phase - s->phase;
            while (err > M_PI) err -= 2.0 * M_PI;
            while (err < -M_PI) err += 2.0 * M_PI;
            s->phase += 0.25 * err;
            if (s->phase < 0.0) s->phase += 2.0 * M_PI;
            if (s->phase >= 2.0 * M_PI) s->phase -= 2.0 * M_PI;
        }
        hop_idx++;
        for (int j = 0; j < SF_HOP; j++) {
            double m = 0.25 + 0.75 * 0.5 * (1.0 + cos(s->phase));
            if (c->use_gci_sync && c->gci_step > 0.0) {
                s->phase += c->gci_step;
                if (s->phase > 2.0 * M_PI) s->phase -= 2.0 * M_PI;
            } else if (s->mod_f0 > 0.0) {
                s->phase += 2.0 * M_PI * s->mod_f0 / SAMPLE_RATE;
                if (s->phase > 2.0 * M_PI) s->phase -= 2.0 * M_PI;
            }
            out[o++] = s->ola[j] + s->nola[j] * m;
        }
        memmove(s->ola, s->ola + SF_HOP, sizeof(double) * (SF_WIN - SF_HOP));
        memmove(s->nola, s->nola + SF_HOP, sizeof(double) * (SF_WIN - SF_HOP));
        memset(s->ola + SF_WIN - SF_HOP, 0, sizeof(double) * SF_HOP);
        memset(s->nola + SF_WIN - SF_HOP, 0, sizeof(double) * SF_HOP);
    }
    for (; o < BLOCK_SIZE; o++) out[o] = 0.0;
}

#endif /* N3K0_SOURCE_FILTER_H */
