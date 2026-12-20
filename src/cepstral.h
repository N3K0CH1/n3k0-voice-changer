#ifndef N3K0_CEPSTRAL_H
#define N3K0_CEPSTRAL_H

/* ------------------------------------------------------------------ */
/* Pure Minimum-Phase True-Envelope Cepstral Shifter (singing / 0 st)  */
/*                                                                     */
/* Replaces RubberBand R3 in "Off · singing" mode: keeps 100% of the   */
/* singer's real phase, glottal pulses, vibrato, breath, and           */
/* transients intact while shifting the vocal-tract spectral envelope  */
/* directly via minimum-phase real-cepstrum folding.                   */
/*                                                                     */
/* Uses iterative True-Envelope (Imai 1983, 3 iterations) + high-F0    */
/* soprano lifter cap (<= 0.85 * T0 above 180 Hz) so high singing      */
/* notes up to 700 Hz never suffer harmonic valley dip-bias or comb    */
/* artifacts. Runs in a single pass including speaker-anchored         */
/* Peterson & Barney warp, H1*-H2*, glottal tilt, breath, & fricatives.*/
/*                                                                     */
/* Standard mode:    nfft = 2048, hop = 256, Lmax = 128 (37.3 ms DSP)  */
/* Low-latency mode: nfft = 1024, hop = 256, Lmax =  96 (16.0 ms DSP)  */
/* ------------------------------------------------------------------ */
#define CEP_MAX_N 2048
#define CEP_MAX_NB (CEP_MAX_N / 2 + 1)
#define CEP_HOP 256
#define CEP_MAX_LAT (CEP_MAX_N - CEP_HOP)
#define CEP_TE_ITERS 3

typedef struct {
    int n, nb, hop, lat, lmax;
    double ola_scale;
    Cpx tw[CEP_MAX_N / 2];
    int bitrev[CEP_MAX_N];
    double win[CEP_MAX_N];
    double hist[CEP_MAX_N];
    double newbuf[CEP_HOP];
    int fill;
    double ola[CEP_MAX_N], nola[CEP_MAX_N];
    double gs[CEP_MAX_NB];
    double rtab[CEP_MAX_NB], ftab[CEP_MAX_NB];
    double tab_formant, tab_warp, tab_fric, tab_vtl;
    double h12_ema;
    double phase, mod_f0;
    double prev_rms;
    int prev_voiced;
    uint32_t rng;
    double f0, voicing;
    int voiced, fricative;
    long frames, voiced_frames, fric_frames;
    double h1_boost_db;
    int gs_nonzero;
} CepStage;

static void cep_fft(const CepStage *s, Cpx *x, int inverse) {
    const int N = s->n;
    for (int i = 0; i < N; i++) {
        int j = s->bitrev[i];
        if (i < j) {
            Cpx t = x[i];
            x[i] = x[j];
            x[j] = t;
        }
    }
    for (int len = 2; len <= N; len <<= 1) {
        int half = len / 2, step = N / len;
        for (int i = 0; i < N; i += len) {
            for (int j = 0; j < half; j++) {
                Cpx w = s->tw[j * step];
                if (inverse) w.im = -w.im;
                Cpx u = x[i + j], v = x[i + j + half];
                Cpx t = {v.re * w.re - v.im * w.im, v.re * w.im + v.im * w.re};
                x[i + j].re = u.re + t.re;
                x[i + j].im = u.im + t.im;
                x[i + j + half].re = u.re - t.re;
                x[i + j + half].im = u.im - t.im;
            }
        }
    }
    if (inverse) {
        double inv = 1.0 / N;
        for (int i = 0; i < N; i++) {
            x[i].re *= inv;
            x[i].im *= inv;
        }
    }
}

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
    s->n = low_latency ? 1024 : 2048;
    s->nb = s->n / 2 + 1;
    s->hop = CEP_HOP;
    s->lat = s->n - s->hop;
    s->lmax = low_latency ? 96 : 128;
    s->ola_scale = (double)s->hop / (0.5 * s->n);
    for (int k = 0; k < s->n / 2; k++) {
        s->tw[k].re = cos(-2.0 * M_PI * k / s->n);
        s->tw[k].im = sin(-2.0 * M_PI * k / s->n);
    }
    int bits = 0;
    while ((1 << bits) < s->n) bits++;
    for (int i = 0; i < s->n; i++) {
        int r = 0;
        for (int b = 0; b < bits; b++)
            if (i & (1 << b)) r |= 1 << (bits - 1 - b);
        s->bitrev[i] = r;
    }
    for (int n = 0; n < s->n; n++)
        s->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / s->n));
    s->rng = 0x9E3779B9u;
    s->h12_ema = 10.0;
    s->tab_formant = s->tab_warp = s->tab_fric = s->tab_vtl = -1.0;
    for (int k = 0; k < s->nb; k++) s->rtab[k] = s->ftab[k] = k;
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
        /* full speaker-anchored Peterson & Barney warp (no RubberBand underneath) */
        double f_ref = f / vtl;
        double w;
        if (Fu >= 1.0) {
            double shape = (pb_ratio(f_ref) - 1.0) / (PB_MEAN - 1.0);
            w = 1.0 + (Fu - 1.0) * (1.0 + c->warp * (shape - 1.0));
        } else {
            double shape_log = log(pb_ratio(f_ref)) / log(PB_MEAN);
            w = exp(log(Fu) * (1.0 + c->warp * (shape_log - 1.0)));
        }
        /* taper smoothly back to 1.0 across 6.5-8.5 kHz to keep studio air natural & avoid Nyquist clamp */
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
    static Cpx X[CEP_MAX_N], C[CEP_MAX_N], Z[CEP_MAX_N];
    static double logm[CEP_MAX_NB], env[CEP_MAX_NB], A[CEP_MAX_NB], G[CEP_MAX_NB];
    static double cep[CEP_MAX_N], lw[CEP_MAX_N];
    const int N = s->n, NB = s->nb;
    double e = 0.0;
    for (int n = 0; n < N; n++) {
        X[n].re = s->hist[n] * s->win[n];
        X[n].im = 0.0;
        e += s->hist[n] * s->hist[n];
    }
    double rms = sqrt(e / N);
    cep_fft(s, X, 0);

    const int need_shift = (fabs(c->formant - 1.0) > 1e-3) || (c->light > 1e-4) ||
                           (c->breath > 1e-4) || (fabs(c->fric - 1.0) > 1e-3);
    if (!need_shift && !s->gs_nonzero && !c->track_voicing) {
        /* exact bit-transparent identity path when flat */
        s->frames++;
        s->voiced = 0;
        s->fricative = 0;
        s->f0 = 0.0;
        s->h1_boost_db = 0.0;
        s->prev_voiced = 0;
        s->prev_rms = rms;
        cep_fft(s, X, 1);
        for (int n = 0; n < N; n++) s->ola[n] += X[n].re * s->win[n] * s->ola_scale;
        return;
    }

    double e_tot = 1e-20, e_hf = 0.0;
    for (int k = 0; k < NB; k++) {
        double p = X[k].re * X[k].re + X[k].im * X[k].im;
        logm[k] = 0.5 * log(p + 1e-18);
        e_tot += p;
        if (k * (double)SAMPLE_RATE / N > 3000.0) e_hf += p;
    }
    for (int k = 0; k < N; k++) {
        C[k].re = logm[k <= N / 2 ? k : N - k];
        C[k].im = 0.0;
    }
    cep_fft(s, C, 1);
    for (int n = 0; n < N; n++) cep[n] = C[n].re;

    /* cepstral pitch + voicing (for H1*-H2*, breath, and fricative detection) */
    const int qlo = SAMPLE_RATE / 700;
    const int qhi = (SAMPLE_RATE / 75 < N / 2 - 1) ? (SAMPLE_RATE / 75) : (N / 2 - 1);
    int qb = qlo;
    for (int q = qlo + 1; q <= qhi; q++)
        if (cep[q] > cep[qb]) qb = q;
    /* prefer true fundamental over 2*T0 subharmonic peak on high singing notes */
    while (qb / 2 >= qlo && cep[qb / 2] >= 0.70 * cep[qb]) qb /= 2;
    double vpk = cep[qb];
    double qf = qb;
    if (qb > qlo && qb < qhi) {
        double a = cep[qb - 1], b = cep[qb], cc = cep[qb + 1], den = a - 2 * b + cc;
        if (fabs(den) > 1e-12) qf = qb + clampd(0.5 * (a - cc) / den, -0.5, 0.5);
    }
    int active = rms > 0.0005;
    int v_active = rms > c->min_rms;
    s->voiced = v_active && vpk > SF_VTHR;
    s->voicing = vpk;
    s->f0 = s->voiced ? SAMPLE_RATE / qf : 0.0;
    /* classify fricatives over `active` (matching formant-shift guard) so quiet /s/ tails are not warped */
    s->fricative = active && vpk <= SF_VTHR && (e_hf / e_tot) > 0.45;
    s->frames++;
    if (s->voiced) s->voiced_frames++;
    if (s->fricative) s->fric_frames++;

    /* lifter width: sharp fixed Lmax (128 @ 2048, 96 @ 1024), smoothly capped below T0 above 180 Hz */
    int L = s->lmax;
    if (active) {
        const int hlo = SAMPLE_RATE / 700, hhi = SAMPLE_RATE / 180;
        int hb = hlo;
        for (int q = hlo + 1; q <= hhi; q++)
            if (cep[q] > cep[hb]) hb = q;
        while (hb / 2 >= hlo && cep[hb / 2] >= 0.70 * cep[hb]) hb /= 2;
        if (cep[hb] > 0.09) {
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
        lw[n] = w;
        C[n].re = cep[n] * w;
        C[n].im = 0.0;
    }
    cep_fft(s, C, 0);
    for (int k = 0; k < NB; k++) env[k] = C[k].re;

    /* iterative True-Envelope (Imai 1983): tracks harmonic peaks, eliminates high-F0 dip bias */
    if (active && need_shift) {
        for (int k = 0; k < NB; k++) A[k] = logm[k];
        for (int it = 0; it < CEP_TE_ITERS; it++) {
            for (int k = 0; k < NB; k++) A[k] = fmax(A[k], env[k]);
            for (int k = 0; k < N; k++) {
                C[k].re = A[k <= N / 2 ? k : N - k];
                C[k].im = 0.0;
            }
            cep_fft(s, C, 1);
            for (int n = 0; n < N; n++) {
                C[n].re *= lw[n];
                C[n].im = 0.0;
            }
            cep_fft(s, C, 0);
            for (int k = 0; k < NB; k++) env[k] = C[k].re;
        }
    }

    /* ---- gains (log domain, nepers) ---- */
    memset(G, 0, sizeof(double) * NB);
    cep_tables(s, c);
    if (c->light <= 0.0 || !s->voiced) s->h1_boost_db = 0.0;
    if (active) {
        if (s->fricative) {
            if (fabs(c->fric - 1.0) > 0.0005)
                for (int k = 1; k < NB; k++) G[k] += cep_interp_bin(env, NB, s->ftab[k]) - env[k];
        } else if (fabs(c->formant - 1.0) > 1e-3) {
            for (int k = 1; k < NB; k++) G[k] += cep_interp_bin(env, NB, s->rtab[k]) - env[k];
        }
    }
    if (s->voiced && c->light > 0.0) {
        double bf = s->f0 * N / SAMPLE_RATE;
        double delta_db = 0.0;
        if (c->adapt_light) {
            /* logm[] is pre-shift unwarped input spectrum, so use raw measured F1/F2 directly */
            double f1_in = c->f1;
            double b1_in = c->b1;
            double f2_in = c->f2;
            double b2_in = c->b2;
            if (s->voicing > 0.10 && rms > 1.5 * c->min_rms && f1_in > 2.0 * s->f0 && b1_in > 0.0) {
                double h1 = -1e9, h2 = -1e9;
                int h1_lo = (int)(bf * 0.8), h1_hi = (int)(bf * 1.2) + 1;
                int h2_lo = (int)(bf * 1.8), h2_hi = (int)(bf * 2.2) + 1;
                if (h1_lo < 1) h1_lo = 1;
                if (h2_lo <= h1_hi) h2_lo = h1_hi + 1;
                for (int k = h1_lo; k <= h1_hi && k < NB; k++) h1 = fmax(h1, logm[k]);
                for (int k = h2_lo; k <= h2_hi && k < NB; k++) h2 = fmax(h2, logm[k]);
                if (h1 > -1e8 && h2 > -1e8) {
                    double h12_raw = 8.6859 * (h1 - h2);
                    double corr = (formant_resp_db(s->f0, f1_in, b1_in) + formant_resp_db(s->f0, f2_in, b2_in)) -
                                  (formant_resp_db(2.0 * s->f0, f1_in, b1_in) +
                                   formant_resp_db(2.0 * s->f0, f2_in, b2_in));
                    double h12_star = h12_raw - corr;
                    if (isfinite(h12_star) && h12_star > -30.0 && h12_star < 40.0)
                        s->h12_ema += 0.002 * (h12_star - s->h12_ema);
                }
            }
            if (c->voice_mode == MODE_MASC)
                delta_db = -clampd(s->h12_ema - c->h1_target, 0.0, 6.0) * c->light;
            else
                delta_db = clampd(c->h1_target - s->h12_ema, 0.0, 6.0) * c->light;
        } else {
            delta_db = (c->voice_mode == MODE_MASC ? -6.0 : 6.0) * c->light;
        }
        s->h1_boost_db = delta_db;
        if (fabs(delta_db) > 0.05)
            for (int k = 1; k < NB; k++) {
                double z = log2(((double)k / bf)) / 0.30;
                if (fabs(z) < 4.0) G[k] += delta_db / 8.6859 * exp(-0.5 * z * z);
            }
        if (fabs(c->tilt_db_oct) > 0.01) {
            for (int k = 1; k < NB; k++) {
                double f = (double)k * SAMPLE_RATE / N;
                double oct = clampd(log2(f / 700.0), -1.6, 2.6);
                double env_w = smoothstep(120.0, 260.0, f) * (1.0 - smoothstep(4200.0, 6200.0, f));
                G[k] += (c->tilt_db_oct * oct * env_w) / 8.6859;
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
        double g = clampd(G[k], -gmax, gmax);
        s->gs[k] = (1.0 - g_alpha) * s->gs[k] + g_alpha * g;
        if (fabs(s->gs[k]) > max_gs) max_gs = fabs(s->gs[k]);
    }
    s->gs_nonzero = (max_gs > 1e-5);

    /* ---- apply minimum-phase filter via real-cepstrum folding ---- */
    static double X_hf_pow[CEP_MAX_NB];
    if (s->gs_nonzero) {
        for (int k = 0; k < N; k++) {
            C[k].re = s->gs[k <= N / 2 ? k : N - k];
            C[k].im = 0.0;
        }
        cep_fft(s, C, 1);
        for (int n = 1; n < N / 2; n++) {
            C[n].re *= 2.0;
            C[n].im = 0.0;
        }
        for (int n = N / 2 + 1; n < N; n++) {
            C[n].re = 0.0;
            C[n].im = 0.0;
        }
        C[0].im = 0.0;
        C[N / 2].im = 0.0;
        cep_fft(s, C, 0);
        for (int k = 0; k < NB; k++) {
            double mag = exp(C[k].re);
            double gr = mag * cos(C[k].im), gi = mag * sin(C[k].im);
            double xr = X[k].re, xi = X[k].im;
            X[k].re = xr * gr - xi * gi;
            X[k].im = xr * gi + xi * gr;
            X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
        }
    } else {
        for (int k = 0; k < NB; k++) X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
    }
    for (int k = 1; k < N / 2; k++) {
        X[N - k].re = X[k].re;
        X[N - k].im = -X[k].im;
    }
    cep_fft(s, X, 1);
    for (int n = 0; n < N; n++) s->ola[n] += X[n].re * s->win[n] * s->ola_scale;

    /* ---- aspiration noise (voiced frames only) ---- */
    double vamt = s->voiced ? clampd((s->voicing - SF_VTHR) / SF_VTHR, 0.0, 1.0) : 0.0;
    if (c->breath > 0.0 && vamt > 0.0) {
        double e_voice = 0.0, e_shape = 0.0;
        static double shp[CEP_MAX_NB];
        for (int k = 1; k < NB; k++) {
            double f = (double)k * SAMPLE_RATE / N;
            double hp = smoothstep(1800.0, 3500.0, f) * (1.0 - smoothstep(13000.0, 18000.0, f));
            shp[k] = hp > 0.0 ? exp(env[k] + s->gs[k]) * hp : 0.0;
            if (f >= 2000.0 && f <= 8000.0) {
                e_voice += X_hf_pow[k];
                e_shape += shp[k] * shp[k];
            }
        }
        double ratio_db = -20.0 + 20.0 * c->breath;
        double scale = e_shape > 1e-30 ? sqrt(e_voice * pow(10.0, ratio_db / 10.0) / e_shape) * (0.5 + 0.5 * vamt) : 0.0;
        Z[0].re = Z[0].im = 0.0;
        for (int k = 1; k < NB; k++) {
            double mag = shp[k] * scale;
            double ph = 2.0 * M_PI * cep_rand(s);
            Z[k].re = mag * cos(ph);
            Z[k].im = mag * sin(ph);
        }
        Z[N / 2].re = shp[N / 2] * scale;
        Z[N / 2].im = 0.0;
        for (int k = 1; k < N / 2; k++) {
            Z[N - k].re = Z[k].re;
            Z[N - k].im = -Z[k].im;
        }
        cep_fft(s, Z, 1);
        for (int n = 0; n < N; n++) s->nola[n] += Z[n].re * s->win[n] * s->ola_scale;
        s->mod_f0 = s->f0;
    }
}

static void cep_process(CepStage *s, const double *in, double *out, const SFCtl *c) {
    int o = 0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        s->newbuf[s->fill++] = in[i];
        if (s->fill < s->hop) continue;
        s->fill = 0;
        memmove(s->hist, s->hist + s->hop, sizeof(double) * (s->n - s->hop));
        memcpy(s->hist + s->n - s->hop, s->newbuf, sizeof(double) * s->hop);
        cep_frame(s, c);
        for (int j = 0; j < s->hop; j++) {
            double m = 0.25 + 0.75 * 0.5 * (1.0 + cos(s->phase));
            if (s->mod_f0 > 0.0) {
                s->phase += 2.0 * M_PI * s->mod_f0 / SAMPLE_RATE;
                if (s->phase > 2.0 * M_PI) s->phase -= 2.0 * M_PI;
            }
            out[o++] = s->ola[j] + s->nola[j] * m;
        }
        memmove(s->ola, s->ola + s->hop, sizeof(double) * (s->n - s->hop));
        memmove(s->nola, s->nola + s->hop, sizeof(double) * (s->n - s->hop));
        memset(s->ola + s->n - s->hop, 0, sizeof(double) * s->hop);
        memset(s->nola + s->n - s->hop, 0, sizeof(double) * s->hop);
    }
    for (; o < BLOCK_SIZE; o++) out[o] = 0.0;
}


#endif /* N3K0_CEPSTRAL_H */
