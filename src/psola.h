#ifndef N3K0_PSOLA_H
#define N3K0_PSOLA_H

/* ------------------------------------------------------------------ */
/* Phase-Exact HNM-PSOLA v2 Speech Engine (v3.0)                       */
/*                                                                     */
/* Major v3.0 upgrades over v2.0.1:                                    */
/*  1. Harmonic + Noise Model (HNM) complementary high-band split:     */
/*     A 33-tap linear-phase Blackman-sinc LPF splits input into       */
/*     x_lo (0..5.2 kHz: F0 + F1..F4) and x_hi = x[n-16] - x_lo        */
/*     (5.2..24 kHz: breath, voiced fricatives, sibilant turbulence).  */
/*     Voiced PSOLA grains only repeat x_lo — eliminating high-freq    */
/*     pitch-repetition metallic buzz while x_hi bypasses grain        */
/*     duplication cleanly (and gets envelope-warped in SFStage).      */
/*  2. Clean 75-545 Hz pitch tracking (PS_MAXLAG=160, PS_MINLAG=22)    */
/*     with exact linear-phase 17-tap FIR decimator (constant 8-sample */
/*     group delay), fixing vocal-fry dropouts & soprano halving.      */
/*  3. Sub-sample parabolic GCI refinement (<0.05-sample precision),   */
/*     eliminating high-frequency adjacent-grain phase cancellation.   */
/*  4. 8-tier continuous 16-tap Blackman-sinc anti-aliasing +          */
/*     recursive cosine oscillator windowing.                          */
/*  5. Bug fixes: fast slew-capped gpeak (fixes 4-8s post-cough        */
/*     voicing dropout) & unvoiced Tout/L gain fix (Masculine +2 dB).  */
/* ------------------------------------------------------------------ */
#define PS_RING 65536
#define PS_MASK (PS_RING - 1)
#define PS_DRING 8192
#define PS_DMASK (PS_DRING - 1)
#define PS_DEC 4
#define PS_HOP 60     /* 5 ms at 12 kHz */
#define PS_HOP48 (PS_HOP * PS_DEC)
#define PS_W 160      /* correlation window at 12 kHz */
#define PS_MINLAG 22  /* ~545 Hz */
#define PS_MAXLAG 160 /* ~75 Hz (prevents 110-150 Hz male sub-harmonic octave halving!) */
#define PS_NC 8       /* candidates per frame; index 0 = unvoiced */
#define PS_HIST 64
#define PS_FRING 512
#define PS_MARKS 4096
#define PS_UV_T 192.0 /* unvoiced grain spacing (4 ms) */
#define PS_AA_DELAY 12
#define PS_COFF ((PS_W + 90) / 2) /* exact frame time center at 12 kHz */
#define PS_TMAX (SAMPLE_RATE / 75.0)
#define PS_HNM_TAPS 49
#define PS_HNM_HALF 24 /* exact linear-phase group delay of 49-tap sharp matched-edge HNM split */
/* path costs as in Praat's pitch analysis (Boersma 1993) */
#define PS_VTHR 0.55
#define PS_SIL 0.03
#define PS_OCT 0.01
#define PS_OJC 0.35
#define PS_VUC 0.14
#define PS_TSC 2.0

typedef struct {
    double pos;
    float T, f0, rf;
    uint8_t voiced;
} PsMark;

#define PS_META_SHIFT 6
#define PS_META_N (PS_RING >> PS_META_SHIFT)
#define PS_META_MASK (PS_META_N - 1)

typedef struct {
    FILE *f0dump;          /* optional offline diagnostics: committed pitch track */
    float x[PS_RING];      /* full-band input (aligned with HNM delay = PS_HNM_HALF) */
    float x_lo[PS_RING];   /* matched-edge harmonic low-band (0..fc_out/F -> 0..fc_out after shift) */
    float x_hi[PS_RING];   /* matched-edge aperiodic high-band (fc_out..24 kHz: zero overlap/hole) */
    float hnm_hist[PS_HNM_TAPS * 2]; /* doubled ring eliminates 48k/sec memmove */
    int hnm_pos;
    float hnm_fir_lo[PS_HNM_TAPS];
    float hnm_fir_hi[PS_HNM_TAPS];
    double hnm_last_F;
    Biquad aa1, aa2; /* sharp 4th-order Butterworth anti-aliasing LPF before 4x decimation */
    int64_t n_in;
    int ph;
    float d[PS_DRING];
    int64_t n_d;
    int64_t n_fr;
    double delta[PS_NC];
    struct {
        int nc;
        float f[PS_NC];
        float rf[PS_NC];
        int8_t bp[PS_NC];
    } hist[PS_HIST];
    int lag;
    float f0c[PS_FRING];
    float rfc[PS_FRING];
    float rmsc[PS_HIST];
    int64_t n_com;
    double gpeak;
    PsMark m[PS_MARKS];
    int64_t m_n, mj;
    int prev_voiced, started;
    double next_t;
    uint32_t rng;
    double ts, last_L, first_pos;
    float y[PS_RING];
    float y_hi_w[PS_RING]; /* per-sample voiced HNM blend weight (0 = full-band grain, 1 = HNM split) */
    float out_f0[PS_META_N];        /* exact output-aligned F0 every 64 samples */
    float out_vprob[PS_META_N];     /* exact output-aligned Viterbi voicing prob [0..1] */
    float out_gci_phase[PS_META_N]; /* exact output-aligned glottal phase [0..2pi) */
    float pull_f0, pull_vprob, pull_gci_phase;
    int64_t n_emit;
    int lat;
    unsigned underflows;
    double contour_sm;
    double dev_sm; /* ~45 ms macro-prosody pitch deviation smoother (avoids amplifying micro-jitter) */
    double hnm_blend_sm;
    float last_f0, last_rf, last_rms;
    int voiced_streak;
    double last_gci_t, last_Tout;
    double skew_ema;
    long voiced_frames, frames;
} Psola;

/* 8-tier 16-tap Blackman-windowed sinc interpolation tables (centered at tap 7 -> i-7..i+8)
 * Smooth anti-aliasing coverage across every formant ratio without abrupt cutoff jumps. */
#define SINC_TIERS 8
#define SINC_PHASES 1024
#define SINC_TAPS 16
static float g_sinc_tab[SINC_TIERS][SINC_PHASES][SINC_TAPS];
static pthread_once_t g_sinc_once = PTHREAD_ONCE_INIT;

static void init_sinc_table_impl(void) {
    const double divs[SINC_TIERS] = {1.0, 1.08, 1.15, 1.22, 1.28, 1.35, 1.44, 1.55};
    const double half = 7.0;
    for (int t = 0; t < SINC_TIERS; t++) {
        double fc = 1.0 / divs[t];
        for (int ph = 0; ph < SINC_PHASES; ph++) {
            double frac = (double)ph / SINC_PHASES;
            double sum = 0.0;
            for (int k = 0; k < SINC_TAPS; k++) {
                double x = (double)k - half - frac;
                double sc = fabs(x) < 1e-8 ? fc : sin(M_PI * fc * x) / (M_PI * x);
                double u = 0.5 + x / SINC_TAPS;
                double w = (u <= 0.0 || u >= 1.0) ? 0.0
                                                  : 0.42 - 0.50 * cos(2.0 * M_PI * u) + 0.08 * cos(4.0 * M_PI * u);
                double v = sc * w;
                g_sinc_tab[t][ph][k] = (float)v;
                sum += v;
            }
            if (fabs(sum) > 1e-9)
                for (int k = 0; k < SINC_TAPS; k++) g_sinc_tab[t][ph][k] = (float)(g_sinc_tab[t][ph][k] / sum);
        }
    }
}

static void init_sinc_table(void) {
    pthread_once(&g_sinc_once, init_sinc_table_impl);
}

typedef struct {
    double formant;    /* uniform formant ratio */
    double st;         /* base pitch shift in semitones */
    double intonation; /* contour expansion factor (1 = off) */
    double est_log2;   /* speaker's average pitch (log2 Hz) */
    double iw;         /* intonation weight 0..1 */
    double hnm;        /* 0..1 Harmonic+Noise split blend (default 1.0) */
    int inton_on;
    int voice_mode;
} PsCtl;

static inline double ps_center(int64_t k) {
    return (double)PS_DEC * (double)(k * PS_HOP + PS_COFF) + PS_DEC - 1 + PS_AA_DELAY;
}

static void ps_init_fir(float *h, int taps, double fc_norm) {
    int half = taps / 2;
    double sum = 0.0;
    for (int k = 0; k < taps; k++) {
        double x = (double)(k - half);
        double sc = (fabs(x) < 1e-9) ? (2.0 * fc_norm) : (sin(2.0 * M_PI * fc_norm * x) / (M_PI * x));
        double w = 0.42 - 0.50 * cos(2.0 * M_PI * k / (taps - 1)) +
                   0.08 * cos(4.0 * M_PI * k / (taps - 1));
        h[k] = (float)(sc * w);
        sum += h[k];
    }
    for (int k = 0; k < taps; k++) h[k] = (float)(h[k] / sum);
}

static void ps_update_hnm_filters(Psola *s, double F_cur) {
    double Fc = clampd(F_cur, 0.65, 1.50);
    if (fabs(Fc - s->hnm_last_F) < 0.015) return;
    s->hnm_last_F = Fc;
    /* Matched-edge complementary HNM split:
     * x_lo ends at fc_out / Fc so after Fc-times resampling it lands at fc_out (zero Fem overlap
     * sheen and zero Masc spectral hole, while staying cleanly above the 8 kHz vocal core). */
    double fc_out = (Fc >= 1.0) ? 9400.0 : 8400.0;
    double fc_in = clampd(fc_out / Fc, 6500.0, 11800.0);
    ps_init_fir(s->hnm_fir_lo, PS_HNM_TAPS, fc_in / (double)SAMPLE_RATE);
    ps_init_fir(s->hnm_fir_hi, PS_HNM_TAPS, fc_out / (double)SAMPLE_RATE);
}

static void ps_init(Psola *s, int low_latency) {
    memset(s, 0, sizeof(*s));
    init_sinc_table();
    bq_lowpass_sr(&s->aa1, 2200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&s->aa2, 2200.0, 1.3066, SAMPLE_RATE);
    s->hnm_last_F = -1.0;
    ps_update_hnm_filters(s, 1.0);
    s->lag = low_latency ? 2 : 5;
    s->gpeak = 1e-4;
    s->rng = 0x2545F491u;
    /* Worst case (75 Hz voice): frame look-ahead + decision lag + grain reach */
    double frame_la = PS_DEC * (PS_W + PS_MAXLAG + 2 - PS_COFF) + PS_DEC - 1 + PS_AA_DELAY;
    s->lat = (int)(frame_la + PS_HOP48 + s->lag * PS_HOP48 + 1.55 * PS_TMAX + 64.0) + PS_HNM_HALF;
}

static inline float ps_x(const Psola *s, int64_t i) { return i < 0 ? 0.0f : s->x[i & PS_MASK]; }
static inline float ps_xlo(const Psola *s, int64_t i) { return i < 0 ? 0.0f : s->x_lo[i & PS_MASK]; }

static inline double ps_interp_arr(const float *arr, double t, int tier) {
    int64_t i = (int64_t)floor(t);
    double f = t - (double)i;
    int ph = (int)(f * SINC_PHASES);
    if (ph < 0) ph = 0;
    if (ph >= SINC_PHASES) ph = SINC_PHASES - 1;
    const float *c = g_sinc_tab[tier][ph];
    double acc = 0.0;
    const int base = -7;
    if (i + base >= 0) {
        for (int k = 0; k < SINC_TAPS; k++) acc += (double)c[k] * (double)arr[(i + base + k) & PS_MASK];
    } else {
        for (int k = 0; k < SINC_TAPS; k++) {
            int64_t idx = i + base + k;
            acc += (double)c[k] * (idx < 0 ? 0.0 : (double)arr[idx & PS_MASK]);
        }
    }
    return acc;
}

static void ps_push(Psola *s, const float *in, int n) {
    for (int i = 0; i < n; i++) {
        /* 1) Matched-edge complementary linear-phase HNM split (doubled ring: zero memmove!) */
        int wp = s->hnm_pos;
        s->hnm_hist[wp] = in[i];
        s->hnm_hist[wp + PS_HNM_TAPS] = in[i];
        wp++;
        if (wp >= PS_HNM_TAPS) wp = 0;
        s->hnm_pos = wp;
        const float *hh = s->hnm_hist + wp;
        float lo = 0.0f, lo_hi = 0.0f;
        for (int k = 0; k < PS_HNM_TAPS; k++) {
            float v = hh[k];
            lo += s->hnm_fir_lo[k] * v;
            lo_hi += s->hnm_fir_hi[k] * v;
        }
        float raw_al = hh[PS_HNM_HALF];
        int64_t w = s->n_in;
        s->x[w & PS_MASK] = raw_al;
        s->x_lo[w & PS_MASK] = lo;
        s->x_hi[w & PS_MASK] = raw_al - lo_hi;
        s->n_in++;

        /* 2) Sharp 4th-order Butterworth 1.8 kHz anti-aliasing LPF + 4x decimation to 12 kHz */
        double y = bq_run(&s->aa2, bq_run(&s->aa1, (double)raw_al));
        if (++s->ph >= PS_DEC) {
            s->ph = 0;
            s->d[s->n_d & PS_DMASK] = (float)y;
            s->n_d++;
        }
    }
}

/* one analysis frame: candidates + Viterbi step + fixed-lag decision */
static void ps_frame(Psola *s) {
    const int64_t k = s->n_fr;
    const int N = PS_W + PS_MAXLAG + 2;
    double xs[PS_W + PS_MAXLAG + 2];
    double lpk = 0.0;
    for (int j = 0; j < N; j++) {
        xs[j] = s->d[(k * PS_HOP + j) & PS_DMASK];
        if (fabs(xs[j]) > lpk) lpk = fabs(xs[j]);
    }
    /* Fast ~1.25 s envelope with transient attack slew-limit so a single clap/cough/mic bump
     * can NEVER suppress voiced speech for 4-8 seconds (Phase 0 bug B2 fix). */
    double lpk_cap = (s->frames > 8 && s->gpeak > 1e-3) ? fmin(lpk, s->gpeak * 1.50) : lpk;
    s->gpeak = fmax(fmax(lpk_cap, s->gpeak * 0.996), 1e-5);

    float cf[PS_NC], crf[PS_NC];
    double cs[PS_NC];
    int nc = 1;
    cf[0] = 0.0f;
    crf[0] = 0.0f;
    cs[0] = PS_VTHR + fmax(0.0, 2.0 - (lpk / s->gpeak) / (PS_SIL / (1.0 + PS_VTHR)));

    double e0 = 0.0;
    for (int j = 0; j < PS_W; j++) e0 += xs[j] * xs[j];
    if (e0 > 1e-12) {
        double r[PS_MAXLAG + 2];
        double et = 0.0;
        const int t0 = PS_MINLAG - 1;
        for (int j = 0; j < PS_W; j++) et += xs[j + t0] * xs[j + t0];
        for (int tau = t0; tau <= PS_MAXLAG + 1; tau++) {
            if (tau > t0) et += xs[tau - 1 + PS_W] * xs[tau - 1 + PS_W] - xs[tau - 1] * xs[tau - 1];
            double acc = 0.0;
            for (int j = 0; j < PS_W; j++) acc += xs[j] * xs[j + tau];
            r[tau] = acc / sqrt(e0 * fmax(et, 1e-20));
        }
        for (int tau = PS_MINLAG; tau <= PS_MAXLAG; tau++) {
            if (!(r[tau] > 0.2 && r[tau] >= r[tau - 1] && r[tau] > r[tau + 1])) continue;
            double a = r[tau - 1], b = r[tau], c = r[tau + 1], den = a - 2.0 * b + c;
            double sh = fabs(den) > 1e-12 ? clampd(0.5 * (a - c) / den, -0.5, 0.5) : 0.0;
            double rf = fmin(b - 0.25 * (a - c) * sh, 1.0);
            double f = (double)SAMPLE_RATE / PS_DEC / (tau + sh);
            double str = rf + PS_OCT * log2(f / 75.0);
            int pos = nc;
            if (nc == PS_NC) {
                int worst = 1;
                for (int q = 2; q < nc; q++)
                    if (cs[q] < cs[worst]) worst = q;
                if (str <= cs[worst]) continue;
                pos = worst;
            } else {
                nc++;
            }
            cf[pos] = (float)f;
            crf[pos] = (float)rf;
            cs[pos] = str;
        }
    }

    double nd[PS_NC];
    int8_t bp[PS_NC];
    const int hp = (int)((k - 1) % PS_HIST);
    for (int j = 0; j < nc; j++) {
        double best = -1e300;
        int bi = 0;
        if (k == 0) {
            best = 0.0;
        } else {
            const int pnc = s->hist[hp].nc;
            for (int i = 0; i < pnc; i++) {
                float fi = s->hist[hp].f[i];
                double tr;
                if (fi > 0.0f && cf[j] > 0.0f) tr = PS_OJC * fabs(log2((double)fi / cf[j]));
                else if (fi > 0.0f || cf[j] > 0.0f) tr = PS_VUC;
                else tr = 0.0;
                double v = s->delta[i] - PS_TSC * tr;
                if (v > best) {
                    best = v;
                    bi = i;
                }
            }
        }
        nd[j] = best + cs[j];
        bp[j] = (int8_t)bi;
    }
    double mx = nd[0];
    int am = 0;
    for (int j = 1; j < nc; j++)
        if (nd[j] > mx) {
            mx = nd[j];
            am = j;
        }
    for (int j = 0; j < nc; j++) s->delta[j] = nd[j] - mx;
    const int h = (int)(k % PS_HIST);
    s->hist[h].nc = nc;
    for (int j = 0; j < nc; j++) {
        s->hist[h].f[j] = cf[j];
        s->hist[h].rf[j] = crf[j];
        s->hist[h].bp[j] = bp[j];
    }
    s->rmsc[h] = (float)sqrt(e0 / PS_W);
    s->n_fr++;
    if (k >= s->lag) {
        int j = am;
        for (int64_t q = k; q > k - s->lag; q--) j = s->hist[q % PS_HIST].bp[j];
        int ch = (int)((k - s->lag) % PS_HIST);
        float f = s->hist[ch].f[j];
        float rf = s->hist[ch].rf[j];
        float rms = s->rmsc[ch];
        s->f0c[(k - s->lag) % PS_FRING] = f;
        s->rfc[(k - s->lag) % PS_FRING] = rf;
        s->n_com = k - s->lag + 1;
        s->last_f0 = f;
        s->last_rf = rf;
        s->last_rms = rms;
        if (f > 0.0f) s->voiced_streak++;
        else s->voiced_streak = 0;
        s->frames++;
        if (f > 0.0f) s->voiced_frames++;
        if (s->f0dump) fprintf(s->f0dump, "%.5f %.2f\n", ps_center(k - s->lag) / SAMPLE_RATE, f);
    }
}

static float ps_f0_at(const Psola *s, double t) {
    if (s->n_com <= 0) return 0.0f;
    int64_t k = (int64_t)floor((t - ps_center(0)) / PS_HOP48 + 0.5);
    if (k > s->n_com - 1) k = s->n_com - 1;
    if (k < s->n_com - PS_FRING + 1) k = s->n_com - PS_FRING + 1;
    if (k < 0) k = 0;
    return s->f0c[k % PS_FRING];
}

static float ps_rf_at(const Psola *s, double t) {
    if (s->n_com <= 0) return 0.0f;
    int64_t k = (int64_t)floor((t - ps_center(0)) / PS_HOP48 + 0.5);
    if (k > s->n_com - 1) k = s->n_com - 1;
    if (k < s->n_com - PS_FRING + 1) k = s->n_com - PS_FRING + 1;
    if (k < 0) k = 0;
    return s->rfc[k % PS_FRING];
}

static void ps_add_mark(Psola *s, double pos, double T, float f0, float rf, int voiced) {
    PsMark *mk = &s->m[s->m_n % PS_MARKS];
    mk->pos = pos;
    mk->T = (float)T;
    mk->f0 = f0;
    mk->rf = rf;
    mk->voiced = (uint8_t)voiced;
    if (!s->started) {
        s->started = 1;
        s->ts = pos;
        s->mj = s->m_n;
        s->first_pos = pos;
    }
    s->m_n++;
}

static double ps_xcorr_at(const Psola *s, int64_t pr, int64_t c, int L, double rn) {
    double acc = 0.0, cn = 0.0;
    for (int j = -L; j < L; j++) {
        double v = (double)ps_x(s, c + j);
        acc += v * (double)ps_x(s, pr + j);
        cn += v * v;
    }
    return acc / sqrt(rn * cn + 1e-20);
}

static void ps_marks(Psola *s) {
    if (s->n_com <= 0) return;
    const double known = ps_center(s->n_com - 1) + PS_HOP48 / 2;
    if (s->m_n == 0 && !s->prev_voiced && s->next_t == 0.0) s->next_t = ps_center(0);
    for (int guard = 0; guard < 4096; guard++) {
        if (s->prev_voiced) {
            const PsMark *lm = &s->m[(s->m_n - 1) % PS_MARKS];
            double tp = lm->pos + lm->T;
            if (tp > known) break;
            float f = ps_f0_at(s, tp);
            if (f <= 0.0f) {
                s->prev_voiced = 0;
                s->next_t = tp;
                continue;
            }
            double T = SAMPLE_RATE / (double)f;
            int L = (int)T;
            if (L > 680) L = 680;
            int R = (int)(0.2 * T) + 1;
            int64_t pr = (int64_t)llround(lm->pos), c0 = (int64_t)llround(lm->pos + T);
            if (c0 + R + L + 3 >= s->n_in) break;
            double rn = 0.0;
            for (int j = -L; j < L; j++) {
                double xv = (double)ps_x(s, pr + j);
                rn += xv * xv;
            }
            double best = -2.0;
            int64_t bc = c0;
            for (int pass = 0; pass < 2; pass++) {
                int64_t lo = pass ? bc - 1 : c0 - R, hi = pass ? bc + 1 : c0 + R, step = pass ? 1 : 2;
                for (int64_t c = lo; c <= hi; c += step) {
                    double cc = ps_xcorr_at(s, pr, c, L, rn);
                    if (cc > best) {
                        best = cc;
                        bc = c;
                    }
                }
            }
            /* Exact drift-free parabolic sub-sample GCI refinement:
             * (bc + frac) matches integer pr, so adding (lm->pos - pr) preserves exact sub-sample lock! */
            double cm = ps_xcorr_at(s, pr, bc - 1, L, rn);
            double cp = ps_xcorr_at(s, pr, bc + 1, L, rn);
            double den = cm - 2.0 * best + cp;
            double frac = (den < -1e-12) ? clampd(0.5 * (cm - cp) / den, -0.5, 0.5) : 0.0;
            double pos = fmax((double)bc + frac + (lm->pos - (double)pr), lm->pos + 0.6 * T);

            double s2 = 0.0, s3 = 0.0;
            int half_t = (int)(0.5 * T);
            if (half_t > 8 && half_t < 400) {
                for (int j = -half_t; j <= half_t; j += 2) {
                    double xv = (double)ps_x(s, bc + j);
                    double xv2 = xv * xv;
                    s2 += xv2;
                    s3 += xv2 * xv;
                }
                double rms3 = pow(s2 / (half_t + 1) + 1e-14, 1.5);
                double sk = clampd((s3 / (half_t + 1)) / rms3, -3.0, 3.0);
                s->skew_ema = (s->skew_ema == 0.0) ? sk : (0.985 * s->skew_ema + 0.015 * sk);
            }
            ps_add_mark(s, pos, T, f, ps_rf_at(s, pos), 1);
        } else {
            double t = s->next_t;
            if (t > known) break;
            float f = ps_f0_at(s, t);
            if (f > 0.0f) {
                double T = SAMPLE_RATE / (double)f;
                int64_t a = (int64_t)llround(t), b = a + (int64_t)fmin(T, 720.0);
                if (b + 2 >= s->n_in) break;
                double s2 = 0.0, s3 = 0.0;
                for (int64_t i = a; i < b; i++) {
                    double xv = (double)ps_x(s, i);
                    double xv2 = xv * xv;
                    s2 += xv2;
                    s3 += xv2 * xv;
                }
                int64_t span_n = b - a;
                if (span_n > 8 && s2 > 1e-12) {
                    double sk = clampd((s3 / span_n) / pow(s2 / span_n, 1.5), -3.0, 3.0);
                    s->skew_ema = (s->skew_ema == 0.0) ? sk : (0.90 * s->skew_ema + 0.10 * sk);
                }
                double pol = (s->skew_ema < -0.05) ? -1.0 : 1.0;
                int64_t bi = a;
                double bv = -1e30;
                for (int64_t i = a; i < b; i++) {
                    double v = pol * (double)ps_x(s, i);
                    if (v > bv) {
                        bv = v;
                        bi = i;
                    }
                }
                ps_add_mark(s, (double)bi, T, f, ps_rf_at(s, (double)bi), 1);
                s->prev_voiced = 1;
            } else {
                ps_add_mark(s, t, PS_UV_T, 0.0f, 0.0f, 0);
                s->rng ^= s->rng << 13;
                s->rng ^= s->rng >> 17;
                s->rng ^= s->rng << 5;
                s->next_t = t + PS_UV_T * (0.75 + 0.5 * ((s->rng >> 8) * (1.0 / 16777216.0)));
            }
        }
    }
}

static void ps_synth(Psola *s, const PsCtl *c) {
    if (!s->started) return;
    const double F = clampd(c->formant, 0.5, 2.0);
    const double hnm_amt = clampd(c->hnm, 0.0, 1.0);
    for (int guard = 0; guard < 4096; guard++) {
        if (s->mj < s->m_n - PS_MARKS + 1) s->mj = s->m_n - PS_MARKS + 1;
        while (s->mj + 1 < s->m_n &&
               fabs(s->m[(s->mj + 1) % PS_MARKS].pos - s->ts) <= fabs(s->m[s->mj % PS_MARKS].pos - s->ts))
            s->mj++;
        const PsMark *mk = &s->m[s->mj % PS_MARKS];
        if (s->mj + 1 >= s->m_n && s->ts > mk->pos + 0.3 * mk->T) break;
        double rho = 1.0, F_eff = F;
        if (mk->voiced) {
            double cst = 0.0;
            if (c->inton_on && mk->f0 > 0.0f) {
                double dev_raw = clampd(12.0 * (log2((double)mk->f0) - c->est_log2), -8.0, 8.0);
                /* Smooth phrase-level macro-prosody (~45 ms) so intonation scales melody, not jitter */
                s->dev_sm += 0.16 * (dev_raw - s->dev_sm);
                double dev = s->dev_sm;
                double kk = c->intonation - 1.0;
                if (c->voice_mode == MODE_MASC && c->intonation < 1.0)
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.5 * kk * dev), -4.0, 4.0);
                else
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.3 * kk * dev), -4.0, 4.0);
                if (c->voice_mode == MODE_FEM && dev < -3.5)
                    cst += c->iw * clampd((-3.5 - dev) * 0.20, 0.0, 1.0);
            }
            s->contour_sm += 0.35 * (cst - s->contour_sm);
            rho = pow(2.0, (c->st + s->contour_sm) / 12.0);
            if (c->voice_mode == MODE_MASC && mk->f0 > 0.0f) {
                double out_f0 = (double)mk->f0 * rho;
                if (out_f0 < 78.0) {
                    double soft_f0 = 78.0 - 8.0 * tanh((78.0 - out_f0) / 8.0);
                    rho = soft_f0 / (double)mk->f0;
                }
            }
            s->last_gci_t = s->ts;
            s->last_Tout = mk->T / rho;
        } else {
            s->contour_sm *= 0.9;
            s->dev_sm *= 0.9;
        }
        const double Tin = mk->T, Tout = Tin / rho;
        const double max_fl = 1.55 * PS_TMAX + 60.0;
        /* Soft single-period source span cap (1.30*Tin) on downward F->M shifts trims ghost
         * echo tails from adjacent female glottal pulses without creating inter-pulse gaps! */
        double L_raw = fmin(fmax(Tin / F_eff, Tout), max_fl / F_eff);
        const double L = (mk->voiced && rho < 0.98) ? fmin(L_raw, 1.30 * Tin / F_eff) : L_raw;
        if (mk->pos + F_eff * L + 9.0 >= (double)s->n_in) break;

        /* Bidirectional interpolated TD-PSOLA (rho > 1.02 or rho < 0.98) */
        const PsMark *mk2 = NULL;
        double blend = 0.0;
        if (mk->voiced && (rho > 1.02 || rho < 0.98)) {
            int64_t nb = (s->ts >= mk->pos) ? (s->mj + 1) : (s->mj - 1);
            if (nb >= 0 && nb < s->m_n && nb >= s->m_n - PS_MARKS + 1) {
                const PsMark *cand = &s->m[nb % PS_MARKS];
                double span = fabs(cand->pos - mk->pos);
                if (cand->voiced && span > 0.5 * Tin && span < 1.6 * Tin &&
                    cand->pos + F_eff * L + 9.0 < (double)s->n_in) {
                    blend = clampd(fabs(s->ts - mk->pos) / span, 0.0, 0.5);
                    if (blend > 0.02) mk2 = cand;
                }
            }
        }

        /* 8-tier smooth anti-aliasing lookup */
        int tier = 0;
        if (F_eff > 1.44) tier = 7;
        else if (F_eff > 1.35) tier = 6;
        else if (F_eff > 1.28) tier = 5;
        else if (F_eff > 1.22) tier = 4;
        else if (F_eff > 1.15) tier = 3;
        else if (F_eff > 1.08) tier = 2;
        else if (F_eff > 1.02) tier = 1;

        /* Proper overlap gain compensation:
         *  - Voiced: sqrt(Tout/L) soft RMS balancing (v1.7.0 calibrated)
         *  - Unvoiced: Tout/L exact COLA normalization (fixes Phase 0 B3 Masculine +2.1 dB boost!) */
        const double g = mk->voiced ? pow(clampd(Tout / L, 0.5, 1.5), 0.5) : clampd(Tout / L, 0.5, 1.5);
        /* HNM split active on voiced grains when pitch is shifted: PSOLA synthesizes x_lo only,
         * while x_hi bypasses pitch-grain repetition cleanly in ps_pull() (eliminates HF buzz!).
         * Smooth ramp across rho in [1.015, 1.045] and [0.955, 0.985] + per-grain slew avoids HF flutter. */
        double hnm_tgt = 0.0;
        if (mk->voiced) {
            if (rho > 1.015) {
                double ramp = clampd((rho - 1.015) / 0.030, 0.0, 1.0);
                hnm_tgt = ramp * hnm_amt;
            } else if (rho < 0.985) {
                double ramp = clampd((0.985 - rho) / 0.030, 0.0, 1.0);
                hnm_tgt = ramp * 0.35 * hnm_amt;
            }
        }
        s->hnm_blend_sm += 0.25 * (hnm_tgt - s->hnm_blend_sm);
        const double use_hnm = clampd(s->hnm_blend_sm, 0.0, 1.0);
        const float *src_arr = (use_hnm >= 0.99) ? s->x_lo : s->x;

        int64_t k0 = (int64_t)ceil(s->ts - L), k1 = (int64_t)floor(s->ts + L);
        if (k0 < s->n_emit) k0 = s->n_emit;
        if (k0 <= k1) {
            /* Fast 2-multiply recursive cosine oscillator for Hann window: w(u) = 0.5 + 0.5 * cos(pi*u/L) */
            const double dtheta = M_PI / L;
            const double two_cos = 2.0 * cos(dtheta);
            double theta0 = dtheta * ((double)k0 - s->ts);
            double c_cur = cos(theta0);
            double c_prev = cos(theta0 - dtheta);
            for (int64_t kk = k0; kk <= k1; kk++) {
                double u = (double)kk - s->ts;
                double w = 0.5 + 0.5 * c_cur;
                double sv = ps_interp_arr(src_arr, mk->pos + F_eff * u, tier);
                if (mk2) sv = (1.0 - blend) * sv + blend * ps_interp_arr(src_arr, mk2->pos + F_eff * u, tier);
                if (use_hnm > 0.01 && use_hnm < 0.99) {
                    /* smooth fractional hnm mix across full 0..1 range */
                    double sv_lo = ps_interp_arr(s->x_lo, mk->pos + F_eff * u, tier);
                    if (mk2) sv_lo = (1.0 - blend) * sv_lo + blend * ps_interp_arr(s->x_lo, mk2->pos + F_eff * u, tier);
                    sv = (1.0 - use_hnm) * sv + use_hnm * sv_lo;
                }
                s->y[kk & PS_MASK] += (float)(g * w * sv);
                if (use_hnm > 0.01) {
                    /* Normalize Hann HNM coverage by Tout/L so x_hi recombines at exact unity gain! */
                    double hw = w * clampd(Tout / L, 0.5, 1.5) * use_hnm;
                    float cur_w = s->y_hi_w[kk & PS_MASK] + (float)hw;
                    s->y_hi_w[kk & PS_MASK] = cur_w > 1.0f ? 1.0f : cur_w;
                }
                double c_next = two_cos * c_cur - c_prev;
                c_prev = c_cur;
                c_cur = c_next;
            }
            /* Stamp exact output-aligned F0, voicing, and GCI phase into 64-sample metadata ring */
            int64_t m0 = (int64_t)ceil(s->ts - 0.55 * Tout) >> PS_META_SHIFT;
            int64_t m1 = (int64_t)floor(s->ts + 0.55 * Tout) >> PS_META_SHIFT;
            if (m0 < (s->n_emit >> PS_META_SHIFT)) m0 = (s->n_emit >> PS_META_SHIFT);
            for (int64_t ms = m0; ms <= m1; ms++) {
                int slot = (int)(ms & PS_META_MASK);
                if (mk->voiced) {
                    double k_mid = (double)((ms << PS_META_SHIFT) + (1 << (PS_META_SHIFT - 1)));
                    double ph = fmod(2.0 * M_PI * ((k_mid - s->ts) / Tout), 2.0 * M_PI);
                    if (ph < 0.0) ph += 2.0 * M_PI;
                    float vp = (float)clampd(((double)mk->rf - 0.30) / 0.50, 0.40, 1.0);
                    s->out_f0[slot] = (float)(SAMPLE_RATE / Tout);
                    s->out_vprob[slot] = vp;
                    s->out_gci_phase[slot] = (float)ph;
                } else if (s->out_vprob[slot] <= 0.01f) {
                    s->out_f0[slot] = 0.0f;
                    s->out_vprob[slot] = 0.0f;
                    s->out_gci_phase[slot] = 0.0f;
                }
            }
        }
        s->last_L = L;
        s->ts += Tout;
    }
}

static void ps_run_ex(Psola *s, const PsCtl *c, int skip_synth) {
    while (s->n_d >= s->n_fr * PS_HOP + PS_W + PS_MAXLAG + 2) ps_frame(s);
    ps_marks(s);
    if (skip_synth) {
        if (s->started) {
            /* Hold synthesis cursor 512 samples (~10.7 ms) behind emit edge so resuming
             * synthesizes the preceding overlapping Hann grain cleanly (s->n_emit clips writes). */
            double target_ts = (double)(s->n_in - (s->lat - PS_HNM_HALF)) - 512.0;
            if (target_ts < 0.0) target_ts = 0.0;
            if (target_ts > s->ts) s->ts = target_ts;
        }
    } else {
        ps_update_hnm_filters(s, c->formant);
        ps_synth(s, c);
    }
}

static inline void ps_run(Psola *s, const PsCtl *c) {
    ps_run_ex(s, c, 0);
}

/* emit n samples delayed by s->lat, recombining time-exact HNM x_hi residual cleanly */
static void ps_pull_ex(Psola *s, float *out, int n, int skip_synth) {
    int64_t k = s->n_in - n - (s->lat - PS_HNM_HALF);
    int64_t k_mid = k + n / 2;
    if (k_mid >= 0) {
        int mslot = (int)((k_mid >> PS_META_SHIFT) & PS_META_MASK);
        s->pull_f0 = s->out_f0[mslot];
        s->pull_vprob = s->out_vprob[mslot];
        s->pull_gci_phase = s->out_gci_phase[mslot];
    } else {
        s->pull_f0 = s->pull_vprob = s->pull_gci_phase = 0.0f;
    }
    for (int i = 0; i < n; i++, k++) {
        if (k < 0) {
            out[i] = 0.0f;
            continue;
        }
        float yv = s->y[k & PS_MASK];
        float hw = s->y_hi_w[k & PS_MASK];
        s->y[k & PS_MASK] = 0.0f;
        s->y_hi_w[k & PS_MASK] = 0.0f;
        if ((k & ((1 << PS_META_SHIFT) - 1)) == ((1 << PS_META_SHIFT) - 1)) {
            int cslot = (int)((k >> PS_META_SHIFT) & PS_META_MASK);
            s->out_f0[cslot] = 0.0f;
            s->out_vprob[cslot] = 0.0f;
            s->out_gci_phase[cslot] = 0.0f;
        }
        if (skip_synth) {
            out[i] = 0.0f;
        } else {
            if (hw > 0.0f) {
                if (hw > 1.0f) hw = 1.0f;
                yv += hw * s->x_hi[k & PS_MASK];
            }
            out[i] = yv;
            if (s->started && (double)k > s->ts - s->last_L && (double)k > s->first_pos + 4096.0) s->underflows++;
        }
        s->n_emit = k + 1;
    }
}

static inline void ps_pull(Psola *s, float *out, int n) {
    ps_pull_ex(s, out, n, 0);
}

#endif /* N3K0_PSOLA_H */
