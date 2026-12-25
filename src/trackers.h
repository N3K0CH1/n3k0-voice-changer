#ifndef N3K0_TRACKERS_H
#define N3K0_TRACKERS_H

/* ------------------------------------------------------------------ */
/* Speaker PitchTracker: fed by Psola's Viterbi F0 (zero duplicate YIN)*/
/* Uses a confidence-weighted leaky log2-F0 histogram median with      */
/* Empirical Bayes cold-start and NO octave-folding lockup.            */
/* ------------------------------------------------------------------ */
#define PT_BINS 96
#define PT_LO_HZ 55.0
#define PT_HI_HZ 550.0
#define PT_INIT_N 18
#define PT_LO_L2 5.7813597135246600  /* log2(55.0) */
#define PT_HI_L2 9.1032878084120220  /* log2(550.0) */

typedef struct {
    double f0_now;
    double est_log2; /* running median of the speaker's voiced pitch (log2 Hz) */
    double iqr_st;   /* interquartile pitch spread (semitones) */
    double hist[PT_BINS];
    double n_eff;    /* effective clean voiced frames in histogram */
    int ready;
    int init_n;
    double f0_hist3[3], f0_med;
    int hist_n, was_voiced;
    /* fast probe for dual-timescale speaker-change detection */
    double probe_log2;
    double probe_n;
} PitchTracker;

static void pt_seed_hist(PitchTracker *t, double l2, double weight) {
    memset(t->hist, 0, sizeof(t->hist));
    double span = (PT_HI_L2 - PT_LO_L2) / PT_BINS;
    double pos = (l2 - PT_LO_L2) / span;
    double sigma_bins = 0.14 / span; /* ~1.7 st Gaussian seed around prior */
    double sum = 0.0;
    for (int b = 0; b < PT_BINS; b++) {
        double d = ((b + 0.5) - pos) / sigma_bins;
        double v = exp(-0.5 * d * d);
        t->hist[b] = v;
        sum += v;
    }
    if (sum > 0.0) {
        double sc = weight / sum;
        for (int b = 0; b < PT_BINS; b++) t->hist[b] *= sc;
    }
    t->n_eff = weight;
    t->est_log2 = l2;
    t->iqr_st = 4.0;
    t->ready = weight >= PT_INIT_N;
    t->init_n = (int)fmin(weight, (double)PT_INIT_N);
    t->probe_log2 = l2;
    t->probe_n = fmin(weight, 20.0);
}

static void pt_init(PitchTracker *t, double f0_init, double conf_init) {
    memset(t, 0, sizeof(*t));
    if (f0_init >= PT_LO_HZ && f0_init <= 500.0) {
        double w = (isfinite(conf_init) && conf_init >= 0.0) ? clampd(conf_init * 240.0, 40.0, 240.0) : 140.0;
        pt_seed_hist(t, log2(f0_init), w);
    }
}

static double pt_quantile(const PitchTracker *t, double q, double total) {
    if (total <= 0.0) return t->est_log2;
    double target = q * total, acc = 0.0;
    double step = (PT_HI_L2 - PT_LO_L2) / PT_BINS;
    for (int b = 0; b < PT_BINS; b++) {
        double h = t->hist[b];
        if (acc + h >= target && h > 1e-12) {
            double frac = clampd((target - acc) / h, 0.0, 1.0);
            return PT_LO_L2 + ((double)b + frac) * step;
        }
        acc += h;
    }
    return PT_HI_L2;
}

static void pt_update_stats(PitchTracker *t) {
    double total = 0.0;
    for (int b = 0; b < PT_BINS; b++) total += t->hist[b];
    t->n_eff = total;
    if (total > 1e-9) {
        t->est_log2 = pt_quantile(t, 0.50, total);
        double q25 = pt_quantile(t, 0.25, total);
        double q75 = pt_quantile(t, 0.75, total);
        t->iqr_st = clampd(12.0 * (q75 - q25), 1.5, 16.0);
    }
}

/* Feed one committed Viterbi frame from Psola (5 ms hop).
 * quality_ok: passes SNR, periodicity, streak & pitch-slope adaptation gates. */
static void pt_feed_frame(PitchTracker *t, double f0, double rf, int quality_ok, int freeze) {
    t->was_voiced = t->f0_now > 0.0;
    t->f0_now = (f0 >= PT_LO_HZ && f0 <= 550.0) ? f0 : 0.0;
    if (t->f0_now <= 0.0) {
        t->f0_med = 0.0;
        t->hist_n = 0;
        return;
    }
    /* 3-point median over consecutive voiced frames for display & RB intonation contour */
    if (!t->was_voiced) t->hist_n = 0;
    t->f0_hist3[t->hist_n % 3] = t->f0_now;
    t->hist_n++;
    if (t->hist_n >= 3) {
        double h0 = t->f0_hist3[0], h1 = t->f0_hist3[1], h2 = t->f0_hist3[2];
        t->f0_med = fmax(fmin(h0, h1), fmin(fmax(h0, h1), h2));
    } else {
        t->f0_med = t->f0_now;
    }
    if (freeze || !quality_ok || t->f0_now >= PT_HI_HZ) return;

    double l = log2(t->f0_now);
    double wt = clampd(rf, 0.5, 1.0);

    /* Fast probe always tracks recent clean voiced pitch (even far from anchor, no octave folding) */
    if (t->probe_n < 1.0) {
        t->probe_log2 = l;
        t->probe_n = 1.0;
    } else {
        double pa = t->probe_n < 25.0 ? 1.0 / (t->probe_n + 1.0) : 0.025; /* ~0.2 s τ */
        t->probe_log2 += pa * (l - t->probe_log2);
        if (t->probe_n < 10000.0) t->probe_n += 1.0;
    }

    /* Confidence-adaptive decay: fast lock early, rock-solid memory once established */
    double decay = 1.0;
    if (t->n_eff >= 300.0) decay = 0.9992;      /* ~6 s effective memory of clean steady frames */
    else if (t->n_eff >= 60.0) decay = 0.9975;  /* ~2 s while refining */
    if (decay < 1.0) {
        for (int b = 0; b < PT_BINS; b++) t->hist[b] *= decay;
    }

    /* 3-bin triangular kernel splat (sub-bin anti-quantization) */
    double span = (PT_HI_L2 - PT_LO_L2) / PT_BINS;
    double pos = (l - PT_LO_L2) / span - 0.5;
    int bi = (int)floor(pos + 0.5);
    if (bi < 0) bi = 0;
    if (bi >= PT_BINS) bi = PT_BINS - 1;
    t->hist[bi] += 0.50 * wt;
    if (bi > 0) t->hist[bi - 1] += 0.25 * wt;
    else t->hist[bi] += 0.25 * wt;
    if (bi + 1 < PT_BINS) t->hist[bi + 1] += 0.25 * wt;
    else t->hist[bi] += 0.25 * wt;
    pt_update_stats(t);
    if (!t->ready) {
        t->init_n = (int)fmin(t->n_eff, (double)PT_INIT_N);
        if (t->n_eff >= PT_INIT_N) t->ready = 1;
    }
}

static void pt_reset(PitchTracker *t) {
    memset(t->hist, 0, sizeof(t->hist));
    t->n_eff = 0.0;
    t->ready = 0;
    t->init_n = 0;
    t->probe_n = 0.0;
    t->probe_log2 = 0.0;
}

/* ------------------------------------------------------------------ */
/* Timbre (vocal-tract) tracker: bandwidth-gated LPC root solving on   */
/* a 16 kHz copy of steady voiced speech. Uses F1..F4 weighted VTL     */
/* dispersion (calibrated to the GM(F1..F3) Hz scale) plus 4 coarse    */
/* vowel-cluster bins so holding a single vowel cannot bias timbre.    */
/* ------------------------------------------------------------------ */
#define TT_DECIM 3
#define TT_SR (SAMPLE_RATE / TT_DECIM)
#define TT_BUF 2048
#define TT_N 512
#define TT_P 18
#define TT_VBINS 4
#define TT_INIT_N 14
#define REF_MALE_GM 1239.0   /* calibrated on Mini LibriSpeech dev-clean-2 (F3/F4 VTL + bin median, Cohen's d=2.83) */
#define REF_FEMALE_GM 1413.0 /* calibrated on Mini LibriSpeech dev-clean-2 */

typedef struct {
    Biquad aa1, aa2;
    float buf[TT_BUF];
    unsigned wpos, filled, phase;
    double est_log2; /* speaker's balanced VTL estimate (log2 Hz, GM(F1..F3) scale) */
    int ready, frames;
    double conf;     /* 0..1 smooth confidence (frames + vowel diversity) */
    /* per-vowel-cluster stats: 0=hi-front, 1=hi-back, 2=lo-front, 3=lo-back */
    double bin_est[TT_VBINS];
    double bin_n[TT_VBINS];
    int n_vbins;     /* count of populated vowel bins */
    /* fast probe for dual-timescale speaker-change detection */
    double probe_log2;
    double probe_n;
    /* reflection-coefficient stationarity state */
    double prev_rc[TT_P];
    int has_prev_rc;
    /* latest accepted formant estimates (for Iseli & Alwan H1*-H2* correction) */
    double last_f1, last_b1, last_f2, last_b2, last_f3, last_f4;
    double last_gm;
} TimbreTracker;

static void tt_seed_bins(TimbreTracker *t, double l2, double prior_n) {
    for (int b = 0; b < TT_VBINS; b++) {
        t->bin_est[b] = l2;
        t->bin_n[b] = prior_n;
    }
    t->est_log2 = l2;
    t->probe_log2 = l2;
    t->probe_n = fmin(prior_n * 2.0, 12.0);
    t->n_vbins = TT_VBINS;
    t->ready = 1;
    t->frames = (int)(prior_n * TT_VBINS);
    t->conf = clampd(prior_n / 12.0, 0.25, 0.85);
    t->has_prev_rc = 0;
    t->last_f1 = t->last_b1 = t->last_f2 = t->last_b2 = t->last_f3 = t->last_f4 = 0.0;
    t->last_gm = 0.0;
}

static void tt_init(TimbreTracker *t, double gm_init, double conf_init) {
    memset(t, 0, sizeof(*t));
    bq_lowpass_sr(&t->aa1, 6200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&t->aa2, 6200.0, 1.3066, SAMPLE_RATE);
    if (gm_init >= 800.0 && gm_init <= 2200.0) {
        double pn = (isfinite(conf_init) && conf_init >= 0.0) ? clampd(conf_init * 12.0, 4.0, 12.0) : 8.0;
        tt_seed_bins(t, log2(gm_init), pn);
    }
}

static void tt_reset(TimbreTracker *t) {
    t->ready = 0;
    t->frames = 0;
    t->conf = 0.0;
    t->n_vbins = 0;
    t->probe_n = 0.0;
    t->probe_log2 = 0.0;
    t->has_prev_rc = 0;
    t->last_f1 = t->last_b1 = t->last_f2 = t->last_b2 = t->last_f3 = t->last_f4 = 0.0;
    t->last_gm = 0.0;
    for (int b = 0; b < TT_VBINS; b++) {
        t->bin_est[b] = 0.0;
        t->bin_n[b] = 0.0;
    }
}

static inline void tt_feed(TimbreTracker *t, double x) {
    double y = bq_run(&t->aa2, bq_run(&t->aa1, x));
    if (++t->phase >= TT_DECIM) {
        t->phase = 0;
        t->buf[t->wpos] = (float)y;
        t->wpos = (t->wpos + 1) % TT_BUF;
        if (t->filled < TT_BUF) t->filled++;
    }
}

/* Recompute balanced VTL estimate (median across populated scale-invariant vowel bins) */
static void tt_recompute(TimbreTracker *t) {
    double bvals[TT_VBINS];
    int nb = 0, nv = 0;
    double raw_num = 0.0, raw_den = 0.0, tot_n = 0.0, cov_sum = 0.0;
    for (int b = 0; b < TT_VBINS; b++) {
        if (t->bin_n[b] > 0.0) {
            raw_num += t->bin_n[b] * t->bin_est[b];
            raw_den += t->bin_n[b];
            tot_n += t->bin_n[b];
            double w = clampd((t->bin_n[b] - 1.0) / 6.0, 0.0, 1.0);
            cov_sum += w;
            if (t->bin_n[b] >= 3.0) {
                bvals[nb++] = t->bin_est[b];
                nv++;
            }
        }
    }
    t->n_vbins = nv;
    if (nb > 0) {
        for (int i = 1; i < nb; i++) {
            double key = bvals[i];
            int j = i - 1;
            while (j >= 0 && bvals[j] > key) { bvals[j + 1] = bvals[j]; j--; }
            bvals[j + 1] = key;
        }
        t->est_log2 = (nb & 1) ? bvals[nb / 2] : 0.5 * (bvals[nb / 2 - 1] + bvals[nb / 2]);
    } else if (raw_den > 1e-6) {
        t->est_log2 = raw_num / raw_den;
    }
    if (tot_n >= (double)TT_INIT_N || (nv >= 2 && tot_n >= 8.0)) t->ready = 1;
    double cnt = clampd(tot_n / 60.0, 0.0, 1.0);
    double cov = clampd(cov_sum / 2.5, 0.0, 1.0);
    t->conf = t->ready ? clampd(0.55 * cnt + 0.45 * cov, 0.15, 1.0) : 0.0;
}

typedef struct {
    double f, bw;
} Pole;

/* Aberth-Ehrlich solver for monic polynomial z^P + a[1]*z^(P-1) + ... + a[P] = 0 */
static void lpc_roots(const double a[TT_P + 1], double rr[TT_P], double ri[TT_P]) {
    for (int k = 0; k < TT_P; k++) {
        double ang = 2.0 * M_PI * k / TT_P + 0.1234567;
        rr[k] = 0.85 * cos(ang);
        ri[k] = 0.85 * sin(ang);
    }
    for (int it = 0; it < 32; it++) {
        double max_step = 0.0;
        for (int k = 0; k < TT_P; k++) {
            double zr = rr[k], zi = ri[k];
            double pr = 1.0, pi = 0.0, dpr = 0.0, dpi = 0.0;
            for (int j = 1; j <= TT_P; j++) {
                double ndpr = dpr * zr - dpi * zi + pr;
                double ndpi = dpr * zi + dpi * zr + pi;
                dpr = ndpr;
                dpi = ndpi;
                double npr = pr * zr - pi * zi + a[j];
                double npi = pr * zi + pi * zr;
                pr = npr;
                pi = npi;
            }
            double dp2 = dpr * dpr + dpi * dpi;
            if (dp2 < 1e-24) continue;
            double wr = (pr * dpr + pi * dpi) / dp2;
            double wi = (pi * dpr - pr * dpi) / dp2;
            double sr = 0.0, si = 0.0;
            for (int j = 0; j < TT_P; j++) {
                if (j == k) continue;
                double dr = zr - rr[j], di = zi - ri[j];
                double d2 = dr * dr + di * di;
                if (d2 > 1e-20) {
                    sr += dr / d2;
                    si -= di / d2;
                }
            }
            double qr = 1.0 - (wr * sr - wi * si);
            double qi = -(wr * si + wi * sr);
            double q2 = qr * qr + qi * qi;
            if (q2 < 1e-24) continue;
            double dzr = (wr * qr + wi * qi) / q2;
            double dzi = (wi * qr - wr * qi) / q2;
            double st = hypot(dzr, dzi);
            if (st > 0.5) {
                dzr *= 0.5 / st;
                dzi *= 0.5 / st;
                st = 0.5;
            }
            rr[k] -= dzr;
            ri[k] -= dzi;
            if (st > max_step) max_step = st;
        }
        if (max_step < 1e-6) break;
    }
}

static double lpc_env_db(const double a[TT_P + 1], double f) {
    double w = 2.0 * M_PI * f / TT_SR;
    double re = 0.0, im = 0.0;
    for (int j = 0; j <= TT_P; j++) {
        re += a[j] * cos(j * w);
        im -= a[j] * sin(j * w);
    }
    return -10.0 * log10(re * re + im * im + 1e-20);
}

/* Scale-invariant vowel binning using (F1/F3, F2/F3) ratios (VTL-independent!) */
static int tt_vowel_bin(double f1, double f2, double f3) {
    double r1 = f1 / f3;
    double r2 = f2 / f3;
    if (r1 < 0.20) return (r2 >= 0.62) ? 0 : 1; /* high-front vs high-back */
    return (r2 >= 0.56) ? 2 : 3;                /* low-front vs low-back */
}

/* returns 1 if a steady oral vowel frame was accepted.
 * delay_samples: offset backwards from buffer head in 48 kHz samples to align with PSOLA's frame.
 * freeze_adapt: when non-zero, updates live display/H1-H2 formants (last_f1..last_f4, last_gm)
 * without mutating speaker-adaptation VTL bins, probe, ready, or confidence. */
static int tt_analyze(TimbreTracker *t, double f0_now, int delay_samples, int freeze_adapt) {
    unsigned off = (unsigned)clampd((double)delay_samples / TT_DECIM, 0.0, (double)(TT_BUF - TT_N - 2));
    if (t->filled < TT_N + 1 + off) return 0;
    double x[TT_N], r[TT_P + 1], a[TT_P + 1], tmp[TT_P + 1], rc[TT_P];
    unsigned start = (t->wpos + TT_BUF - TT_N - 1 - off) % TT_BUF;
    double prev = t->buf[start];
    for (int i = 0; i < TT_N; i++) {
        double s = t->buf[(start + 1 + (unsigned)i) % TT_BUF];
        double w = 0.54 - 0.46 * cos(2.0 * M_PI * i / (TT_N - 1));
        x[i] = (s - 0.97 * prev) * w; /* pre-emphasis + Hamming */
        prev = s;
    }
    for (int k = 0; k <= TT_P; k++) {
        double s = 0.0;
        for (int i = k; i < TT_N; i++) s += x[i] * x[i - k];
        r[k] = s;
    }
    if (r[0] < 1e-10) return 0;
    r[0] *= 1.0001;
    for (int k = 1; k <= TT_P; k++) r[k] *= exp(-0.5 * pow(2.0 * M_PI * 60.0 * k / TT_SR, 2));

    /* Levinson-Durbin */
    double err = r[0];
    memset(a, 0, sizeof(a));
    a[0] = 1.0;
    for (int i = 1; i <= TT_P; i++) {
        double acc = r[i];
        for (int j = 1; j < i; j++) acc += a[j] * r[i - j];
        double k = -acc / err;
        if (fabs(k) >= 0.999) return 0;
        rc[i - 1] = k;
        memcpy(tmp, a, sizeof(a));
        for (int j = 1; j < i; j++) a[j] = tmp[j] + k * tmp[i - j];
        a[i] = k;
        err *= (1.0 - k * k);
        if (err <= 0.0) return 0;
    }

    /* Reflection-coefficient stationarity screen: prefer steady vowel nuclei over transitions */
    double rc_delta = 0.0;
    if (t->has_prev_rc) {
        for (int i = 0; i < TT_P; i++) rc_delta += fabs(rc[i] - t->prev_rc[i]);
        rc_delta /= TT_P;
    }
    memcpy(t->prev_rc, rc, sizeof(rc));
    int was_has = t->has_prev_rc;
    t->has_prev_rc = 1;
    if (was_has && rc_delta > 0.14) return 0; /* fast consonant-vowel transition */

    /* Exact LPC roots -> frequency + bandwidth */
    double rr[TT_P], ri[TT_P];
    lpc_roots(a, rr, ri);
    Pole poles[TT_P];
    int np = 0;
    const double f_lo = fmax(220.0, 1.15 * f0_now);
    for (int k = 0; k < TT_P; k++) {
        if (ri[k] <= 1e-6) continue;
        double mag = hypot(rr[k], ri[k]);
        if (mag < 0.70 || mag > 0.999) continue;
        double f = atan2(ri[k], rr[k]) * TT_SR / (2.0 * M_PI);
        double bw = -log(mag) * TT_SR / M_PI;
        if (f < f_lo || f > 5400.0 || bw > 680.0) continue;
        poles[np].f = f;
        poles[np].bw = bw;
        np++;
    }
    if (np < 2) return 0;
    for (int i = 1; i < np; i++) {
        Pole key = poles[i];
        int j = i - 1;
        while (j >= 0 && poles[j].f > key.f) { poles[j + 1] = poles[j]; j--; }
        poles[j + 1] = key;
    }

    Pole F1 = {0, 0}, F2 = {0, 0}, F3 = {0, 0}, F4 = {0, 0};
    for (int i = 0; i < np; i++) {
        double f = poles[i].f, bw = poles[i].bw;
        if (!F1.f) {
            if (f <= 1050.0 && bw <= 420.0) F1 = poles[i];
        } else if (!F2.f) {
            if (f >= fmax(F1.f + 250.0, 620.0) && f <= 3000.0 && bw <= 500.0) F2 = poles[i];
        } else if (!F3.f) {
            if (f >= fmax(F2.f + 300.0, 1650.0) && f <= 4100.0 && bw <= 580.0) F3 = poles[i];
        } else if (!F4.f) {
            if (f >= fmax(F3.f + 380.0, 2750.0) && f <= 5400.0 && bw <= 680.0) F4 = poles[i];
        }
    }
    if (!F1.f || !F2.f) return 0;

    /* Nasal murmur screen (/m, n, ng/) */
    double e1 = lpc_env_db(a, F1.f);
    double e2 = lpc_env_db(a, F2.f);
    if (F1.f < 430.0 && e1 - e2 > 22.0) return 0;

    /* Gentle trajectory continuity smoothing on display/H1-H2 F1/F2 (prevents single-frame pole jumps).
     * Always updated on valid oral vowels so 2D Vowel Space & Vocal Weight work even when auto_formant=0
     * or when a microphone rolls off F3. */
    if (t->last_f1 > 0.0 && fabs(F1.f - t->last_f1) < 350.0) {
        t->last_f1 = 0.65 * F1.f + 0.35 * t->last_f1;
        t->last_b1 = 0.65 * F1.bw + 0.35 * t->last_b1;
    } else {
        t->last_f1 = F1.f;
        t->last_b1 = F1.bw;
    }
    if (t->last_f2 > 0.0 && fabs(F2.f - t->last_f2) < 650.0) {
        t->last_f2 = 0.65 * F2.f + 0.35 * t->last_f2;
        t->last_b2 = 0.65 * F2.bw + 0.35 * t->last_b2;
    } else {
        t->last_f2 = F2.f;
        t->last_b2 = F2.bw;
    }

    /* Noise-floor ghost-pole rejection for F3/F4 (required for VTL estimation) */
    if (!F3.f) return freeze_adapt ? 1 : 0;
    double e3 = lpc_env_db(a, F3.f);
    if (e3 < e1 - 34.0) return freeze_adapt ? 1 : 0;
    if (F4.f > 0.0 && lpc_env_db(a, F4.f) < e3 - 18.0) F4.f = 0.0;

    /* Vowel-robust VTL estimate using upper formants F3 & F4 mapped to GM(F1..F3) Hz scale
     * (measured on Mini LibriSpeech dev-clean-2: F/M=1.174, Cohen's d=3.00 vs 2.32 for raw GM123). */
    const double gm_offset = 0.3022926947; /* log2((0.5 * 1.5 * 2.5)^(1/3)) */
    double g;
    if (F4.f > 0.0) {
        g = 0.50 * log2(F3.f / 2.5) + 0.50 * log2(F4.f / 3.5) + gm_offset;
    } else {
        g = log2(F3.f / 2.5) + gm_offset;
    }
    t->last_f3 = F3.f;
    t->last_f4 = F4.f;
    t->last_gm = pow(2.0, g);

    if (freeze_adapt) return 1;

    /* Fast probe always tracks recent clean vowel VTL (used by joint speaker-change detector) */
    if (t->probe_n < 1.0) {
        t->probe_log2 = g;
        t->probe_n = 1.0;
    } else {
        double pa = t->probe_n < 10.0 ? 1.0 / (t->probe_n + 1.0) : 0.09; /* ~0.25 s τ */
        t->probe_log2 += pa * (g - t->probe_log2);
        if (t->probe_n < 10000.0) t->probe_n += 1.0;
    }

    /* Update ONLY the matching scale-invariant vowel cluster bin (anti-repetition / vowel balancing) */
    int bin = tt_vowel_bin(F1.f, F2.f, F3.f);
    if (t->bin_n[bin] < 1.0) {
        t->bin_est[bin] = g;
        t->bin_n[bin] = 1.0;
    } else {
        /* Reject wild single-frame outliers once the bin is established */
        if (t->bin_n[bin] >= 6.0 && fabs(g - t->bin_est[bin]) > 0.45) return 0;
        double ba = 1.0 / fmin(t->bin_n[bin] + 1.0, 45.0);
        t->bin_est[bin] += ba * (g - t->bin_est[bin]);
        if (t->bin_n[bin] < 120.0) t->bin_n[bin] += 1.0;
    }
    if (t->frames < 100000) t->frames++;
    tt_recompute(t);
    return 1;
}


#endif /* N3K0_TRACKERS_H */
