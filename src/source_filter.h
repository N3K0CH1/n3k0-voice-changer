#ifndef N3K0_SOURCE_FILTER_H
#define N3K0_SOURCE_FILTER_H

/* ------------------------------------------------------------------ */
/* Source-filter stage (STFT 1024 / hop 256, sqrt-Hann, OLA).          */
/* Works on the band-split output of the stretchers and adds what a    */
/* pitch/formant shifter cannot do on its own:                         */
/*  - non-uniform (Fant / Peterson-Barney) formant warp: the female /  */
/*    male formant ratio depends on frequency (F2 of front vowels      */
/*    moves most, back-vowel F2 least); applied as a residual envelope */
/*    warp on top of the speech engine's uniform formant scale        */
/*  - lighter vocal weight: adaptive H1 emphasis towards a target      */
/*    H1-H2 (female voices have a stronger fundamental)                */
/*  - breathiness: envelope-shaped aspiration noise above ~2 kHz,      */
/*    amplitude-modulated synchronously with the output pitch          */
/*  - fricative lift: unvoiced s/sh spectra moved up (female /s/ is    */
/*    higher)                                                          */
/* Envelope: cepstral smoothing with a pitch-adaptive lifter.          */
/* Latency: SF_N - SF_HOP samples.                                     */
/* ------------------------------------------------------------------ */
#define SF_N 1024
#define SF_HOP 256
#define SF_NB (SF_N / 2 + 1)
#define SF_LAT (SF_N - SF_HOP)

typedef struct {
    double re, im;
} Cpx;

static Cpx sf_tw[SF_N / 2];
static int sf_bitrev[SF_N];

static void fft_init(void) {
    for (int k = 0; k < SF_N / 2; k++) {
        sf_tw[k].re = cos(-2.0 * M_PI * k / SF_N);
        sf_tw[k].im = sin(-2.0 * M_PI * k / SF_N);
    }
    int bits = 0;
    while ((1 << bits) < SF_N) bits++;
    for (int i = 0; i < SF_N; i++) {
        int r = 0;
        for (int b = 0; b < bits; b++)
            if (i & (1 << b)) r |= 1 << (bits - 1 - b);
        sf_bitrev[i] = r;
    }
}

/* radix-2 complex FFT of size SF_N; inverse includes the 1/N scaling */
static void fft(Cpx *x, int inverse) {
    for (int i = 0; i < SF_N; i++) {
        int j = sf_bitrev[i];
        if (i < j) {
            Cpx t = x[i];
            x[i] = x[j];
            x[j] = t;
        }
    }
    for (int len = 2; len <= SF_N; len <<= 1) {
        int half = len / 2, step = SF_N / len;
        for (int i = 0; i < SF_N; i += len) {
            for (int j = 0; j < half; j++) {
                Cpx w = sf_tw[j * step];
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
    if (inverse)
        for (int i = 0; i < SF_N; i++) {
            x[i].re /= SF_N;
            x[i].im /= SF_N;
        }
}

typedef struct {
    double formant;   /* uniform ratio already applied by PSOLA (or full ratio in CepStage) */
    double warp;      /* 0..1.5 non-uniformity */
    double light;     /* 0..1 */
    double h1_target; /* dB */
    double breath;    /* 0..1 */
    double fric;      /* ratio */
    double min_rms;   /* frames below this are left untouched */
    int adapt_light;  /* 1 = adapt H1*-H2* via slow EMA, 0 = fixed shift from light slider */
    int voice_mode;   /* MODE_FEM boosts H1; MODE_MASC attenuates H1 (heavier vocal weight) */
    double f1, b1, f2, b2; /* input formant estimates for Iseli & Alwan H1*-H2* correction */
    double vtl_scale; /* speaker-anchored Peterson & Barney frequency scale (gm / 1239) */
    double gci_phase; /* glottal cycle phase (0..2pi) at block start for cycle-locked breath */
    double gci_step;  /* radians per sample */
    int use_gci_sync;
    int use_minph;
    double tilt_db_oct; /* glottal spectral tilt (LF Rd-style) coupled to light */
    int track_voicing;  /* keep cepstral voicing detection active on flat input (e.g. auto_level) */
} SFCtl;

typedef struct {
    double win[SF_N];
    double hist[SF_N];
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
} SFStage;

/* Female/male formant ratio as a function of frequency, from Peterson & Barney (1952)
 * vowel means: F1 region ~1.14, back-vowel F2 ~1.11, front-vowel F2 ~1.23, F3 ~1.17,
 * higher resonances progressively less. */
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
    for (int n = 0; n < SF_N; n++) s->win[n] = sqrt(0.5 - 0.5 * cos(2.0 * M_PI * n / SF_N)); /* periodic sqrt-Hann */
    s->rng = 0x9E3779B9u;
    s->h12_ema = 10.0;
    s->tab_formant = s->tab_warp = s->tab_fric = s->tab_vtl = -1.0;
    for (int k = 0; k < SF_NB; k++) s->rtab[k] = s->ftab[k] = k;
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
        /* Speaker-anchored Peterson & Barney frequency shape */
        double f_ref = f / vtl;
        double w;
        if (Fu >= 1.0) {
            double shape = (pb_ratio(f_ref) - 1.0) / (PB_MEAN - 1.0);
            w = 1.0 + (Fu - 1.0) * (1.0 + c->warp * (shape - 1.0));
        } else {
            /* log-domain inverse for masculinization: front-vowel F2 drops most, back-vowel F2 least */
            double shape_log = log(pb_ratio(f_ref)) / log(PB_MEAN);
            w = exp(log(Fu) * (1.0 + c->warp * (shape_log - 1.0)));
        }
        double r = w / Fu;                                  /* residual relative to the uniform shift */
        r = 1.0 + (r - 1.0) * (1.0 - smoothstep(4500.0, 5500.0, f)); /* leave the high band alone */
        s->rtab[k] = (f / r) * SF_N / SAMPLE_RATE;
        double sr = 1.0 + (c->fric - 1.0) * smoothstep(1500.0, 2500.0, f);
        s->ftab[k] = (f / sr) * SF_N / SAMPLE_RATE;
    }
    s->tab_formant = c->formant;
    s->tab_warp = c->warp;
    s->tab_fric = c->fric;
    s->tab_vtl = vtl;
}

static inline double interp_bin(const double *a, double pos) {
    if (pos <= 0.0) return a[0];
    if (pos >= SF_NB - 1) return a[SF_NB - 1];
    int i = (int)pos;
    double t = pos - i;
    return a[i] + t * (a[i + 1] - a[i]);
}

static inline double sf_rand(SFStage *s) { /* uniform [0,1) */
    s->rng ^= s->rng << 13;
    s->rng ^= s->rng >> 17;
    s->rng ^= s->rng << 5;
    return (s->rng >> 8) * (1.0 / 16777216.0);
}

static void sf_frame(SFStage *s, const SFCtl *c) {
    static Cpx X[SF_N], C[SF_N], Z[SF_N];
    static double logm[SF_NB], env[SF_NB], G[SF_NB], cep[SF_N];
    double e = 0.0;
    for (int n = 0; n < SF_N; n++) {
        X[n].re = s->hist[n] * s->win[n];
        X[n].im = 0.0;
        e += s->hist[n] * s->hist[n];
    }
    double rms = sqrt(e / SF_N);
    fft(X, 0);
    double e_tot = 1e-20, e_hf = 0.0;
    for (int k = 0; k < SF_NB; k++) {
        double p = X[k].re * X[k].re + X[k].im * X[k].im;
        logm[k] = 0.5 * log(p + 1e-18);
        e_tot += p;
        if (k * (double)SAMPLE_RATE / SF_N > 3000.0) e_hf += p;
    }
    /* real cepstrum */
    for (int k = 0; k < SF_N; k++) {
        C[k].re = logm[k <= SF_N / 2 ? k : SF_N - k];
        C[k].im = 0.0;
    }
    fft(C, 1);
    for (int n = 0; n < SF_N; n++) cep[n] = C[n].re;

    /* cepstral pitch + voicing (output-aligned, so H1 and breath modulation match exactly) */
    const int qlo = SAMPLE_RATE / 700;
    const int qhi = (SAMPLE_RATE / 75 < SF_N / 2 - 1) ? (SAMPLE_RATE / 75) : (SF_N / 2 - 1);
    int qb = qlo;
    for (int q = qlo + 1; q <= qhi; q++)
        if (cep[q] > cep[qb]) qb = q;
    /* prefer true fundamental over 2*T0 / 3*T0 subharmonic peak */
    while (qb / 2 >= qlo && cep[qb / 2] >= 0.70 * cep[qb]) qb /= 2;
    double vpk = cep[qb];
    double qf = qb;
    if (qb > qlo && qb < qhi) {
        double a = cep[qb - 1], b = cep[qb], cc = cep[qb + 1], den = a - 2 * b + cc;
        if (fabs(den) > 1e-12) qf = qb + clampd(0.5 * (a - cc) / den, -0.5, 0.5);
    }
    int active = rms > c->min_rms;
    s->voiced = active && vpk > SF_VTHR;
    s->voicing = vpk;
    s->f0 = s->voiced ? SAMPLE_RATE / qf : 0.0;
    if (s->voiced && c->use_gci_sync && c->gci_step > 0.0) {
        /* Avoid N=1024 real-cepstrum quefrency aliasing below 94 Hz (deep masculine voices)
         * by preferring PSOLA's exact output F0 when below 98 Hz or strongly discrepant. */
        double ps_f0 = c->gci_step * SAMPLE_RATE / (2.0 * M_PI);
        if (ps_f0 >= 65.0 && ps_f0 <= 700.0 && (ps_f0 < 98.0 || fabs(log2(s->f0 / ps_f0)) > 0.35)) {
            s->f0 = ps_f0;
            qf = SAMPLE_RATE / ps_f0;
        }
    }
    s->fricative = active && !s->voiced && (e_hf / e_tot) > 0.45;
    s->frames++;
    if (s->voiced) s->voiced_frames++;
    if (s->fricative) s->fric_frames++;

    /* spectral envelope by liftering (cut below the pitch period) */
    int L = s->voiced ? (int)clampd(0.55 * qf, 30.0, 120.0) : 40;
    for (int n = 0; n < SF_N; n++) {
        int q = n <= SF_N / 2 ? n : SF_N - n;
        double w = 0.0;
        if (q < L) w = (q < L * 3 / 4) ? 1.0 : 0.5 + 0.5 * cos(M_PI * (q - L * 3 / 4) / (L / 4.0));
        C[n].re = cep[n] * w;
        C[n].im = 0.0;
    }
    fft(C, 0);
    for (int k = 0; k < SF_NB; k++) env[k] = C[k].re;

    /* ---- gains (log domain, nepers) ---- */
    memset(G, 0, sizeof(G));
    sf_tables(s, c);
    if (c->light <= 0.0 || !s->voiced) s->h1_boost_db = 0.0;
    if (s->voiced) {
        if (fabs(c->formant - 1.0) > 1e-3 && c->warp > 0.0)
            for (int k = 1; k < SF_NB; k++) G[k] += interp_bin(env, s->rtab[k]) - env[k];
        if (c->light > 0.0) {
            double bf = s->f0 * SF_N / SAMPLE_RATE;
            double delta_db = 0.0;
            if (c->adapt_light) {
                /* Measure F1/F2-corrected H1*-H2* on open/mid voiced vowels with a slow speaker-level τ */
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
                    for (int k = h1_lo; k <= h1_hi && k < SF_NB; k++) h1 = fmax(h1, logm[k]);
                    for (int k = h2_lo; k <= h2_hi && k < SF_NB; k++) h2 = fmax(h2, logm[k]);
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
                if (c->voice_mode == MODE_MASC)
                    delta_db = -clampd(s->h12_ema - c->h1_target, 0.0, 6.0) * c->light;
                else
                    delta_db = clampd(c->h1_target - s->h12_ema, 0.0, 6.0) * c->light;
            } else {
                /* fixed, non-drifting H1 shift when "Adapt to my voice" is turned off */
                delta_db = (c->voice_mode == MODE_MASC ? -6.0 : 6.0) * c->light;
            }
            s->h1_boost_db = delta_db;
            if (fabs(delta_db) > 0.05)
                for (int k = 1; k < SF_NB; k++) {
                    double z = log2(((double)k / bf)) / 0.30;
                    if (fabs(z) < 4.0) G[k] += delta_db / 8.6859 * exp(-0.5 * z * z);
                }
            /* Gentle glottal spectral tilt (LF Rd-style slope across ~120 Hz - 6.2 kHz, smooth taper) */
            if (fabs(c->tilt_db_oct) > 0.01) {
                for (int k = 1; k < SF_NB; k++) {
                    double f = (double)k * SAMPLE_RATE / SF_N;
                    double oct = clampd(log2(f / 700.0), -1.6, 2.6);
                    double env_w = smoothstep(120.0, 260.0, f) * (1.0 - smoothstep(4200.0, 6200.0, f));
                    G[k] += (c->tilt_db_oct * oct * env_w) / 8.6859;
                }
            }
        }
    } else if (s->fricative && fabs(c->fric - 1.0) > 0.0005) {
        for (int k = 1; k < SF_NB; k++) G[k] += interp_bin(env, s->ftab[k]) - env[k];
    }
    const double gmax = 10.0 / 8.6859;
    /* Transient-aware smoothing: react fast on voicing flips or sharp consonant/vowel onsets */
    int onset = (s->voiced != s->prev_voiced) || (s->prev_rms > 1e-5 && rms > 2.0 * s->prev_rms);
    double g_alpha = onset ? 0.90 : 0.65;
    s->prev_voiced = s->voiced;
    s->prev_rms = rms;
    for (int k = 0; k < SF_NB; k++) {
        double g = clampd(G[k], -gmax, gmax);
        s->gs[k] = (1.0 - g_alpha) * s->gs[k] + g_alpha * g;
    }

    /* ---- apply (minimum-phase via real cepstrum folding to eliminate pre-echo) and resynthesise ---- */
    static double X_hf_pow[SF_NB];
    if (c->use_minph) {
        for (int k = 0; k < SF_N; k++) {
            C[k].re = s->gs[k <= SF_N / 2 ? k : SF_N - k];
            C[k].im = 0.0;
        }
        fft(C, 1);
        for (int n = 1; n < SF_N / 2; n++) {
            C[n].re *= 2.0;
            C[n].im = 0.0;
        }
        for (int n = SF_N / 2 + 1; n < SF_N; n++) {
            C[n].re = 0.0;
            C[n].im = 0.0;
        }
        C[0].im = 0.0;
        C[SF_N / 2].im = 0.0;
        fft(C, 0);
        for (int k = 0; k < SF_NB; k++) {
            double mag = exp(C[k].re);
            double gr = mag * cos(C[k].im), gi = mag * sin(C[k].im);
            double xr = X[k].re, xi = X[k].im;
            X[k].re = xr * gr - xi * gi;
            X[k].im = xr * gi + xi * gr;
            X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
        }
    } else {
        for (int k = 0; k < SF_NB; k++) {
            double g = exp(s->gs[k]);
            X[k].re *= g;
            X[k].im *= g;
            X_hf_pow[k] = X[k].re * X[k].re + X[k].im * X[k].im;
        }
    }
    for (int k = 1; k < SF_N / 2; k++) {
        X[SF_N - k].re = X[k].re;
        X[SF_N - k].im = -X[k].im;
    }
    fft(X, 1);
    for (int n = 0; n < SF_N; n++) s->ola[n] += X[n].re * s->win[n] * 0.5;

    /* ---- aspiration noise (voiced frames only) ---- */
    double vamt = s->voiced ? clampd((s->voicing - SF_VTHR) / SF_VTHR, 0.0, 1.0) : 0.0;
    if (c->breath > 0.0 && vamt > 0.0) {
        /* noise follows the spectral envelope shape; its level is set relative to the actual voice
         * energy in 2-8 kHz (log-cepstral envelopes sit far below harmonic peaks, so an absolute
         * envelope scale would be inaudible). breath=1 -> aspiration as loud as the harmonics there. */
        double e_voice = 0.0, e_shape = 0.0;
        static double shp[SF_NB];
        for (int k = 1; k < SF_NB; k++) {
            double f = (double)k * SAMPLE_RATE / SF_N;
            double hp = smoothstep(1800.0, 3500.0, f) * (1.0 - smoothstep(13000.0, 18000.0, f));
            shp[k] = hp > 0.0 ? exp(env[k] + s->gs[k]) * hp : 0.0;
            if (f >= 2000.0 && f <= 8000.0) {
                e_voice += X_hf_pow[k];
                e_shape += shp[k] * shp[k];
            }
        }
        double ratio_db = -20.0 + 20.0 * c->breath; /* breath=1: aspiration as strong as the harmonics in 2-8 kHz */
        double scale = e_shape > 1e-30 ? sqrt(e_voice * pow(10.0, ratio_db / 10.0) / e_shape) * (0.5 + 0.5 * vamt) : 0.0;
        Z[0].re = Z[0].im = 0.0;
        for (int k = 1; k < SF_NB; k++) {
            double mag = shp[k] * scale;
            double ph = 2.0 * M_PI * sf_rand(s);
            Z[k].re = mag * cos(ph);
            Z[k].im = mag * sin(ph);
        }
        Z[SF_N / 2].re = shp[SF_N / 2] * scale;
        Z[SF_N / 2].im = 0.0;
        for (int k = 1; k < SF_N / 2; k++) {
            Z[SF_N - k].re = Z[k].re;
            Z[SF_N - k].im = -Z[k].im;
        }
        fft(Z, 1);
        for (int n = 0; n < SF_N; n++) s->nola[n] += Z[n].re * s->win[n] * 0.5;
        s->mod_f0 = s->f0;
    }
}

/* push one engine block (BLOCK_SIZE, multiple of SF_HOP); returns the block delayed by SF_LAT */
static void sf_process(SFStage *s, const double *in, double *out, const SFCtl *c) {
    int o = 0;
    int hop_idx = 0;
    for (int i = 0; i < BLOCK_SIZE; i++) {
        s->newbuf[s->fill++] = in[i];
        if (s->fill < SF_HOP) continue;
        s->fill = 0;
        memmove(s->hist, s->hist + SF_HOP, sizeof(double) * (SF_N - SF_HOP));
        memcpy(s->hist + SF_N - SF_HOP, s->newbuf, sizeof(double) * SF_HOP);
        sf_frame(s, c);
        if (c->use_gci_sync && c->gci_step > 0.0 && s->voiced && hop_idx == 0) {
            /* gently nudge breath modulation phase toward pitch-mark phase (avoid block-rate clicks) */
            double err = c->gci_phase - s->phase;
            while (err > M_PI) err -= 2.0 * M_PI;
            while (err < -M_PI) err += 2.0 * M_PI;
            s->phase += 0.25 * err;
            if (s->phase < 0.0) s->phase += 2.0 * M_PI;
            if (s->phase >= 2.0 * M_PI) s->phase -= 2.0 * M_PI;
        }
        hop_idx++;
        for (int j = 0; j < SF_HOP; j++) {
            /* pulse-synchronous modulation: aspiration is strongest in the open phase */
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
        memmove(s->ola, s->ola + SF_HOP, sizeof(double) * (SF_N - SF_HOP));
        memmove(s->nola, s->nola + SF_HOP, sizeof(double) * (SF_N - SF_HOP));
        memset(s->ola + SF_N - SF_HOP, 0, sizeof(double) * SF_HOP);
        memset(s->nola + SF_N - SF_HOP, 0, sizeof(double) * SF_HOP);
    }
    for (; o < BLOCK_SIZE; o++) out[o] = 0.0; /* never happens: BLOCK_SIZE % SF_HOP == 0 */
}


#endif /* N3K0_SOURCE_FILTER_H */
