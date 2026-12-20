#ifndef N3K0_PSOLA_H
#define N3K0_PSOLA_H

/* ------------------------------------------------------------------ */
/* PSOLA speech engine: causal "change gender" (Praat-style)           */
/*                                                                     */
/* Phase vocoders smear the phase relations inside each glottal pulse, */
/* which is the main source of the "processed" sound on speech. Here   */
/* the voice is cut into two-period grains centred on its glottal      */
/* pulses and re-spaced at the new pitch period (TD-PSOLA). The        */
/* formant shift is done inside every grain by reading it F times      */
/* faster (the per-grain equivalent of Praat's resample + PSOLA).      */
/*                                                                     */
/*  pitch:  normalised cross-correlation candidates every 5 ms on a    */
/*          12 kHz copy + Viterbi path (Boersma 1993 costs) decided    */
/*          with a fixed lag (5 frames, 2 in low-latency mode)         */
/*  marks:  pitch-synchronous, kept at the same position in the cycle  */
/*          by cross-correlation with the previous grain; unvoiced:    */
/*          jittered 4 ms grid                                         */
/*  grains: Hann, half-length max(Tin/F, Tout), cubic interpolation,   */
/*          fractional synthesis positions, constant-overlap gain      */
/* ------------------------------------------------------------------ */
#define PS_RING 65536
#define PS_MASK (PS_RING - 1)
#define PS_DRING 8192
#define PS_DMASK (PS_DRING - 1)
#define PS_DEC 4
#define PS_HOP 60     /* 5 ms at 12 kHz */
#define PS_HOP48 (PS_HOP * PS_DEC)
#define PS_W 160      /* correlation window: one period of the lowest pitch */
#define PS_MINLAG 24  /* 500 Hz */
#define PS_MAXLAG 160 /* 75 Hz */
#define PS_NC 8       /* candidates per frame; index 0 = unvoiced */
#define PS_HIST 64
#define PS_FRING 512
#define PS_MARKS 4096
#define PS_UV_T 192.0 /* unvoiced grain spacing (4 ms) */
#define PS_AA_DELAY 12
#define PS_COFF ((PS_W + 90) / 2) /* frame time: centre of window + a typical lag (measured vs Praat) */
#define PS_TMAX (SAMPLE_RATE / 75.0)
/* path costs as in Praat's pitch analysis (Boersma 1993) */
#define PS_VTHR 0.55 /* Praat uses 0.45 with 3-period windows; 0.55 tuned for 1-period windows */
#define PS_SIL 0.03
#define PS_OCT 0.01
#define PS_OJC 0.35
#define PS_VUC 0.14
#define PS_TSC 2.0 /* time-step correction: 0.01 s / 0.005 s */

typedef struct {
    double pos;
    float T, f0;
    uint8_t voiced;
} PsMark;

static FILE *g_f0dump; /* offline diagnostics: committed pitch track */

typedef struct {
    float x[PS_RING];
    int64_t n_in;
    Biquad aa1, aa2;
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
    int64_t n_emit;
    int lat;
    unsigned underflows;
    double contour_sm;
    float last_f0, last_rf, last_rms;
    int voiced_streak;
    double last_gci_t, last_Tout;
    double skew_ema; /* running voiced waveform skewness -> auto mic polarity for GCI onset marks */
    long voiced_frames, frames;
} Psola;

/* 16-tap Blackman-windowed sinc interpolation tables (centered at tap index 7 -> i-7..i+8)
 * Tier 0: cutoff 1.0    (full BW for F <= 1.05)
 * Tier 1: cutoff 1/1.22 (anti-aliased for 1.05 < F <= 1.22)
 * Tier 2: cutoff 1/1.30 (anti-aliased for 1.22 < F <= 1.30)
 * Tier 3: cutoff 1/1.55 (anti-aliased for F > 1.30, up to manual 1.50x) */
#define SINC_PHASES 1024
#define SINC_TAPS 16
static float g_sinc_tab[4][SINC_PHASES][SINC_TAPS];
static int g_sinc_ready = 0;

static void init_sinc_table(void) {
    if (g_sinc_ready) return;
    const double divs[4] = {1.0, 1.22, 1.30, 1.55};
    const double half = 7.0; /* tap k=7 aligns with x[i] when ps_interp uses base=-7 */
    for (int t = 0; t < 4; t++) {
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
    g_sinc_ready = 1;
}

typedef struct {
    double formant;    /* uniform formant ratio */
    double st;         /* base pitch shift in semitones */
    double intonation; /* contour expansion factor (1 = off) */
    double est_log2;   /* speaker's average pitch (log2 Hz) */
    double iw;         /* intonation weight 0..1 */
    int inton_on;
    int voice_mode;
} PsCtl;

static inline double ps_center(int64_t k) {
    return (double)PS_DEC * (double)(k * PS_HOP + PS_COFF) + PS_DEC - 1 + PS_AA_DELAY;
}

static void ps_init(Psola *s, int low_latency) {
    memset(s, 0, sizeof(*s));
    init_sinc_table();
    bq_lowpass_sr(&s->aa1, 2200.0, 0.5412, SAMPLE_RATE);
    bq_lowpass_sr(&s->aa2, 2200.0, 1.3066, SAMPLE_RATE);
    s->lag = low_latency ? 2 : 5;
    s->gpeak = 1e-4;
    s->rng = 0x2545F491u;
    /* worst case (75 Hz voice): frame look-ahead + decision lag + last mark + grain reach */
    double frame_la = PS_DEC * (PS_W + PS_MAXLAG + 2 - PS_COFF) + PS_DEC - 1 + PS_AA_DELAY;
    s->lat = (int)(frame_la + PS_HOP48 + s->lag * PS_HOP48 + 1.7 * PS_TMAX + 96.0);
}

static inline float ps_x(const Psola *s, int64_t i) { return i < 0 ? 0.0f : s->x[i & PS_MASK]; }

static inline double ps_interp(const Psola *s, double t, int tier) {
    int64_t i = (int64_t)floor(t);
    double f = t - (double)i;
    int ph = (int)(f * SINC_PHASES);
    if (ph < 0) ph = 0;
    if (ph >= SINC_PHASES) ph = SINC_PHASES - 1;
    const float *c = g_sinc_tab[tier][ph];
    double acc = 0.0;
    const int base = -7;
    for (int k = 0; k < SINC_TAPS; k++) acc += (double)c[k] * ps_x(s, i + base + k);
    return acc;
}

static void ps_push(Psola *s, const float *in, int n) {
    for (int i = 0; i < n; i++) {
        s->x[s->n_in & PS_MASK] = in[i];
        s->n_in++;
        double y = bq_run(&s->aa2, bq_run(&s->aa1, in[i]));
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
    s->gpeak = fmax(fmax(lpk, s->gpeak * 0.99913), 1e-5); /* ~4 s half-life peak hold */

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
            /* keep the strongest PS_NC-1 voiced candidates */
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

    /* Viterbi step (maximise strengths minus transition costs) */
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
        if (g_f0dump) fprintf(g_f0dump, "%.5f %.2f\n", ps_center(k - s->lag) / SAMPLE_RATE, f);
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

static void ps_add_mark(Psola *s, double pos, double T, float f0, int voiced) {
    PsMark *mk = &s->m[s->m_n % PS_MARKS];
    mk->pos = pos;
    mk->T = (float)T;
    mk->f0 = f0;
    mk->voiced = (uint8_t)voiced;
    if (!s->started) {
        s->started = 1;
        s->ts = pos;
        s->mj = s->m_n;
        s->first_pos = pos;
    }
    s->m_n++;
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
            int L = (int)T, R = (int)(0.2 * T) + 1;
            int64_t pr = (int64_t)llround(lm->pos), c0 = (int64_t)llround(lm->pos + T);
            if (c0 + R + L + 2 >= s->n_in) break;
            /* same position in the glottal cycle as the previous mark (+ optional soft GCI pull) */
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
                    double acc = 0.0, cn = 0.0;
                    for (int j = -L; j < L; j++) {
                        double v = ps_x(s, c + j);
                        acc += v * ps_x(s, pr + j);
                        cn += v * v;
                    }
                    double cc = acc / sqrt(rn * cn + 1e-20);
                    if (cc > best) {
                        best = cc;
                        bc = c;
                    }
                }
            }
            double pos = fmax((double)bc, lm->pos + 0.6 * T);
            /* gently track mic waveform polarity (third-moment skewness) on steady voiced cycles */
            double s2 = 0.0, s3 = 0.0;
            int half_t = (int)(0.5 * T);
            if (half_t > 8) {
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
            ps_add_mark(s, pos, T, f, 1);
        } else {
            double t = s->next_t;
            if (t > known) break;
            float f = ps_f0_at(s, t);
            if (f > 0.0f) {
                double T = SAMPLE_RATE / (double)f;
                int64_t a = (int64_t)llround(t), b = a + (int64_t)T;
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
                ps_add_mark(s, (double)bi, T, f, 1);
                s->prev_voiced = 1;
            } else {
                ps_add_mark(s, t, PS_UV_T, 0.0f, 0);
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
    for (int guard = 0; guard < 4096; guard++) {
        if (s->mj < s->m_n - PS_MARKS + 1) s->mj = s->m_n - PS_MARKS + 1;
        while (s->mj + 1 < s->m_n &&
               fabs(s->m[(s->mj + 1) % PS_MARKS].pos - s->ts) <= fabs(s->m[s->mj % PS_MARKS].pos - s->ts))
            s->mj++;
        const PsMark *mk = &s->m[s->mj % PS_MARKS];
        /* nearest mark must be certain: either a later mark exists or ts is well inside this one */
        if (s->mj + 1 >= s->m_n && s->ts > mk->pos + 0.3 * mk->T) break;
        double rho = 1.0, F_eff = F;
        if (mk->voiced) {
            double cst = 0.0;
            if (c->inton_on && mk->f0 > 0.0f) {
                double dev = clampd(12.0 * (log2((double)mk->f0) - c->est_log2), -8.0, 8.0);
                double kk = c->intonation - 1.0;
                if (c->voice_mode == MODE_MASC && c->intonation < 1.0)
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.5 * kk * dev), -4.0, 4.0);
                else
                    cst = clampd(c->iw * (dev > 0.0 ? kk * dev : 0.3 * kk * dev), -4.0, 4.0);
                /* Gentle feminine anti-fry cushion: softly lift phrase-final creaky drops */
                if (c->voice_mode == MODE_FEM && dev < -3.5)
                    cst += c->iw * clampd((-3.5 - dev) * 0.20, 0.0, 1.0);
            }
            s->contour_sm += 0.35 * (cst - s->contour_sm);
            rho = pow(2.0, (c->st + s->contour_sm) / 12.0);
            /* Soft masculine low-F0 floor cushion: prevent deep syllables from dropping below ~70 Hz */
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
        }
        const double Tin = mk->T, Tout = Tin / rho;
        const double max_fl = 1.7 * PS_TMAX + 92.0; /* keep grain reach inside ps_init look-ahead budget */
        const double L = fmin(fmax(Tin / F_eff, Tout), max_fl / F_eff);
        if (mk->pos + F_eff * L + 9.0 >= (double)s->n_in) break;
        /* Bidirectional interpolated TD-PSOLA (rho > 1.02 or rho < 0.98): blend adjacent voiced grains
         * to break up repetition buzziness (Fem) and grain-skip roughness (Masc) at 0 ms extra latency. */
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
        int tier = 0;
        if (F_eff > 1.30) tier = 3;
        else if (F_eff > 1.22) tier = 2;
        else if (F_eff > 1.05) tier = 1;
        /* Soft sqrt COLA energy compensation for voiced overlap changes (exact 1.0 for unvoiced):
         * linear Tout/L normalizes coherent DC sum, whereas sqrt(Tout/L) deliberately balances
         * broadband RMS loudness across pitch shifts (tuned & benchmarked in v1.7.0). */
        const double g = mk->voiced ? pow(clampd(Tout / L, 0.5, 1.5), 0.5) : 1.0;
        int64_t k0 = (int64_t)ceil(s->ts - L), k1 = (int64_t)floor(s->ts + L);
        if (k0 < s->n_emit) k0 = s->n_emit;
        for (int64_t kk = k0; kk <= k1; kk++) {
            double u = (double)kk - s->ts;
            double w = 0.5 + 0.5 * cos(M_PI * u / L);
            double sv = ps_interp(s, mk->pos + F_eff * u, tier);
            if (mk2) sv = (1.0 - blend) * sv + blend * ps_interp(s, mk2->pos + F_eff * u, tier);
            s->y[kk & PS_MASK] += (float)(g * w * sv);
        }
        s->last_L = L;
        s->ts += Tout;
    }
}

/* run analysis + synthesis for everything that became available */
static void ps_run(Psola *s, const PsCtl *c) {
    while (s->n_d >= s->n_fr * PS_HOP + PS_W + PS_MAXLAG + 2) ps_frame(s);
    ps_marks(s);
    ps_synth(s, c);
}

/* emit n samples delayed by s->lat */
static void ps_pull(Psola *s, float *out, int n) {
    int64_t k = s->n_in - n - s->lat;
    for (int i = 0; i < n; i++, k++) {
        if (k < 0) {
            out[i] = 0.0f;
            continue;
        }
        out[i] = s->y[k & PS_MASK];
        s->y[k & PS_MASK] = 0.0f;
        if (s->started && (double)k > s->ts - s->last_L && (double)k > s->first_pos + 4096.0) s->underflows++;
        s->n_emit = k + 1;
    }
}


#endif /* N3K0_PSOLA_H */
