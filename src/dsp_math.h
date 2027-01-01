/* ------------------------------------------------------------------ */
/* Unified DSP Math Core: Fast Real-FFT, TPT-SVF, Dynamic De-Esser,   */
/* K-Weighted LUFS Filter, Envelope Peak Limiter & 32-Band Spectrum   */
/*                                                                     */
/* Zero external dependencies, 100% reentrant (no global scratch).    */
/* ------------------------------------------------------------------ */
#ifndef N3K0_DSP_MATH_H
#define N3K0_DSP_MATH_H

#include <math.h>
#include <stdint.h>
#include <string.h>

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

/* ------------------------------------------------------------------ */
/* Fast Packed Real-FFT (computes N-point real FFT via N/2 complex)   */
/* Supports any power-of-2 N <= N3K0_FFT_MAX (up to 4096).            */
/* ------------------------------------------------------------------ */
#define N3K0_FFT_MAX 4096

typedef struct {
    int n;     /* full real FFT length (even power of 2, e.g. 512..4096) */
    int half;  /* n / 2 */
    int nb;    /* n / 2 + 1 */
    double inv_n;
    double inv_half;
    int bitrev[N3K0_FFT_MAX / 2];
    double tw_re[N3K0_FFT_MAX / 4]; /* complex N/2 FFT twiddles */
    double tw_im[N3K0_FFT_MAX / 4];
    double rp_re[N3K0_FFT_MAX / 2]; /* real-pack unpack twiddles: exp(-2*pi*i*k/N) */
    double rp_im[N3K0_FFT_MAX / 2];
} N3k0RFFT;

static void n3k0_rfft_init(N3k0RFFT *p, int n) {
    memset(p, 0, sizeof(*p));
    if (n < 8 || n > N3K0_FFT_MAX || (n & (n - 1)) != 0) n = 1024;
    p->n = n;
    p->half = n / 2;
    p->nb = n / 2 + 1;
    p->inv_n = 1.0 / (double)n;
    p->inv_half = 1.0 / (double)p->half;

    int bits = 0;
    while ((1 << bits) < p->half) bits++;
    for (int i = 0; i < p->half; i++) {
        int r = 0;
        for (int b = 0; b < bits; b++)
            if (i & (1 << b)) r |= 1 << (bits - 1 - b);
        p->bitrev[i] = r;
    }
    for (int k = 0; k < p->half / 2; k++) {
        double a = -2.0 * M_PI * (double)k / (double)p->half;
        p->tw_re[k] = cos(a);
        p->tw_im[k] = sin(a);
    }
    for (int k = 0; k < p->half; k++) {
        double a = -2.0 * M_PI * (double)k / (double)n;
        p->rp_re[k] = cos(a);
        p->rp_im[k] = sin(a);
    }
}

/* Internal in-place complex radix-2 FFT of length p->half */
static void n3k0_cfft_half(const N3k0RFFT *p, double *re, double *im, int inverse) {
    const int M = p->half;
    for (int i = 0; i < M; i++) {
        int j = p->bitrev[i];
        if (i < j) {
            double tr = re[i], ti = im[i];
            re[i] = re[j];
            im[i] = im[j];
            re[j] = tr;
            im[j] = ti;
        }
    }
    for (int len = 2; len <= M; len <<= 1) {
        const int h = len >> 1;
        const int step = M / len;
        if (!inverse) {
            for (int i = 0; i < M; i += len) {
                for (int j = 0; j < h; j++) {
                    const double wr = p->tw_re[j * step];
                    const double wi = p->tw_im[j * step];
                    const int i1 = i + j, i2 = i1 + h;
                    const double vr = re[i2], vi = im[i2];
                    const double tr = vr * wr - vi * wi;
                    const double ti = vr * wi + vi * wr;
                    const double ur = re[i1], ui = im[i1];
                    re[i1] = ur + tr;
                    im[i1] = ui + ti;
                    re[i2] = ur - tr;
                    im[i2] = ui - ti;
                }
            }
        } else {
            for (int i = 0; i < M; i += len) {
                for (int j = 0; j < h; j++) {
                    const double wr = p->tw_re[j * step];
                    const double wi = -p->tw_im[j * step];
                    const int i1 = i + j, i2 = i1 + h;
                    const double vr = re[i2], vi = im[i2];
                    const double tr = vr * wr - vi * wi;
                    const double ti = vr * wi + vi * wr;
                    const double ur = re[i1], ui = im[i1];
                    re[i1] = ur + tr;
                    im[i1] = ui + ti;
                    re[i2] = ur - tr;
                    im[i2] = ui - ti;
                }
            }
        }
    }
    if (inverse) {
        const double inv = p->inv_half;
        for (int i = 0; i < M; i++) {
            re[i] *= inv;
            im[i] *= inv;
        }
    }
}

/* Forward Real-FFT: in[0..N-1] -> out_re[0..N/2], out_im[0..N/2] */
static void n3k0_rfft_fwd(const N3k0RFFT *p, const double *in, double *out_re, double *out_im) {
    const int M = p->half;
    for (int i = 0; i < M; i++) {
        out_re[i] = in[2 * i];
        out_im[i] = in[2 * i + 1];
    }
    n3k0_cfft_half(p, out_re, out_im, 0);

    const double z0r = out_re[0], z0i = out_im[0];
    out_re[0] = z0r + z0i;
    out_im[0] = 0.0;
    out_re[M] = z0r - z0i;
    out_im[M] = 0.0;

    const int q = M / 2;
    for (int k = 1; k < q; k++) {
        const int mk = M - k;
        const double zkr = out_re[k], zki = out_im[k];
        const double zmr = out_re[mk], zmi = out_im[mk];
        const double er = 0.5 * (zkr + zmr);
        const double ei = 0.5 * (zki - zmi);
        const double or_ = 0.5 * (zki + zmi);
        const double oi = -0.5 * (zkr - zmr);
        const double wr = p->rp_re[k], wi = p->rp_im[k];
        const double tr = or_ * wr - oi * wi;
        const double ti = or_ * wi + oi * wr;
        out_re[k] = er + tr;
        out_im[k] = ei + ti;
        out_re[mk] = er - tr;
        out_im[mk] = -(ei - ti);
    }
    if (q > 0) {
        out_im[q] = -out_im[q];
    }
}

/* Inverse Real-FFT (includes 1/N scaling): in_re[0..N/2], in_im[0..N/2] -> out[0..N-1] */
static void n3k0_rfft_inv(const N3k0RFFT *p, const double *in_re, const double *in_im, double *out,
                          double *tmp_re, double *tmp_im) {
    const int M = p->half;
    const double x0 = in_re[0], xm = in_re[M];
    tmp_re[0] = 0.5 * (x0 + xm);
    tmp_im[0] = 0.5 * (x0 - xm);

    const int q = M / 2;
    for (int k = 1; k < q; k++) {
        const int mk = M - k;
        const double xkr = in_re[k], xki = in_im[k];
        const double xmr = in_re[mk], xmi = in_im[mk];
        const double er = 0.5 * (xkr + xmr);
        const double ei = 0.5 * (xki - xmi);
        const double dr = 0.5 * (xkr - xmr);
        const double di = 0.5 * (xki + xmi);
        const double wr = p->rp_re[k], wi = -p->rp_im[k]; /* conj(W_N^k) = exp(+2*pi*i*k/N) */
        /* odd = (dr + j*di) * conj(W_N^k); Z[k] = even + j * odd */
        const double or_ = dr * wr - di * wi;
        const double oi = dr * wi + di * wr;
        tmp_re[k] = er - oi;
        tmp_im[k] = ei + or_;
        tmp_re[mk] = er + oi;
        tmp_im[mk] = -(ei - or_);
    }
    if (q > 0) {
        tmp_re[q] = in_re[q];
        tmp_im[q] = -in_im[q];
    }
    n3k0_cfft_half(p, tmp_re, tmp_im, 1);
    for (int i = 0; i < M; i++) {
        out[2 * i] = tmp_re[i];
        out[2 * i + 1] = tmp_im[i];
    }
}

/* Even-symmetric real-to-real transform via rfft (used for cepstrum <-> log-spectrum):
 * Given half-spectrum H[0..N/2] (real & even), computes real sequence c[0..N-1] = IDFT(H). */
static inline void n3k0_rfft_even_inv(const N3k0RFFT *p, const double *half_spec, double *out_real,
                               double *tmp_re, double *tmp_im) {
    static const double k_zero_im[N3K0_FFT_MAX / 2 + 1] = {0.0};
    n3k0_rfft_inv(p, half_spec, k_zero_im, out_real, tmp_re, tmp_im);
}

/* ------------------------------------------------------------------ */
/* Self-healing Direct-Form II Transposed Biquad (shared DSP helper)  */
/* ------------------------------------------------------------------ */
typedef struct {
    double b0, b1, b2, a1, a2, z1, z2;
} Biquad;

static inline void bq_set(Biquad *b, double b0, double b1, double b2, double a0, double a1, double a2) {
    b->b0 = b0 / a0;
    b->b1 = b1 / a0;
    b->b2 = b2 / a0;
    b->a1 = a1 / a0;
    b->a2 = a2 / a0;
}

static inline void bq_lowpass_sr(Biquad *b, double fc, double q, double sr) {
    double w = 2.0 * M_PI * fc / sr, c = cos(w), al = sin(w) / (2.0 * q);
    bq_set(b, (1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + al, -2.0 * c, 1.0 - al);
}

static inline double bq_run(Biquad *b, double x) {
    double y = b->b0 * x + b->z1;
    double z1 = b->b1 * x - b->a1 * y + b->z2;
    double z2 = b->b2 * x - b->a2 * y;
    if (!isfinite(y) || !isfinite(z1) || !isfinite(z2)) {
        b->z1 = 0.0;
        b->z2 = 0.0;
        return 0.0;
    }
    b->z1 = fabs(z1) < 1e-20 ? 0.0 : z1;
    b->z2 = fabs(z2) < 1e-20 ? 0.0 : z2;
    return fabs(y) < 1e-20 ? 0.0 : y;
}

/* ------------------------------------------------------------------ */
/* Topology-Preserving Transform State-Variable Filter (TPT-SVF)      */
/* Click-free under rapid modulation ( Cytomic / Zavalishin design )  */
/* ------------------------------------------------------------------ */
typedef struct {
    double g, k, a1, a2, a3;
    double m0, m1, m2;
    double ic1eq, ic2eq;
} SvfFilter;

static inline void svf_reset(SvfFilter *s) { s->ic1eq = s->ic2eq = 0.0; }

static inline void svf_set_highpass(SvfFilter *s, double fc, double q, double sr) {
    double g = tan(M_PI * (fc < 10.0 ? 10.0 : (fc > 0.48 * sr ? 0.48 * sr : fc)) / sr);
    double k = 1.0 / (q > 0.05 ? q : 0.05);
    s->g = g;
    s->k = k;
    s->a1 = 1.0 / (1.0 + g * (g + k));
    s->a2 = g * s->a1;
    s->a3 = g * s->a2;
    s->m0 = 1.0;
    s->m1 = -k;
    s->m2 = -1.0;
}

static inline void svf_set_bandpass(SvfFilter *s, double fc, double q, double sr) {
    double g = tan(M_PI * (fc < 10.0 ? 10.0 : (fc > 0.48 * sr ? 0.48 * sr : fc)) / sr);
    double k = 1.0 / (q > 0.05 ? q : 0.05);
    s->g = g;
    s->k = k;
    s->a1 = 1.0 / (1.0 + g * (g + k));
    s->a2 = g * s->a1;
    s->a3 = g * s->a2;
    s->m0 = 0.0;
    s->m1 = k; /* unit-peak bandpass */
    s->m2 = 0.0;
}

static inline void svf_set_bell(SvfFilter *s, double fc, double q, double db, double sr) {
    double A = pow(10.0, db / 40.0);
    double g = tan(M_PI * (fc < 10.0 ? 10.0 : (fc > 0.48 * sr ? 0.48 * sr : fc)) / sr);
    double k = 1.0 / ((q > 0.05 ? q : 0.05) * A);
    s->g = g;
    s->k = k;
    s->a1 = 1.0 / (1.0 + g * (g + k));
    s->a2 = g * s->a1;
    s->a3 = g * s->a2;
    s->m0 = 1.0;
    s->m1 = k * (A * A - 1.0);
    s->m2 = 0.0;
}

static inline void svf_set_lowshelf(SvfFilter *s, double fc, double q, double db, double sr) {
    double A = pow(10.0, db / 40.0);
    double g = tan(M_PI * (fc < 10.0 ? 10.0 : (fc > 0.48 * sr ? 0.48 * sr : fc)) / sr) / sqrt(A);
    double k = 1.0 / (q > 0.05 ? q : 0.05);
    s->g = g;
    s->k = k;
    s->a1 = 1.0 / (1.0 + g * (g + k));
    s->a2 = g * s->a1;
    s->a3 = g * s->a2;
    s->m0 = 1.0;
    s->m1 = k * (A - 1.0);
    s->m2 = A * A - 1.0;
}

static inline void svf_set_highshelf(SvfFilter *s, double fc, double q, double db, double sr) {
    double A = pow(10.0, db / 40.0);
    double g = tan(M_PI * (fc < 10.0 ? 10.0 : (fc > 0.48 * sr ? 0.48 * sr : fc)) / sr) * sqrt(A);
    double k = 1.0 / (q > 0.05 ? q : 0.05);
    s->g = g;
    s->k = k;
    s->a1 = 1.0 / (1.0 + g * (g + k));
    s->a2 = g * s->a1;
    s->a3 = g * s->a2;
    s->m0 = A * A;
    s->m1 = k * (1.0 - A) * A;
    s->m2 = 1.0 - A * A;
}

static inline double svf_run(SvfFilter *s, double v0) {
    if (!isfinite(v0)) v0 = 0.0;
    double v3 = v0 - s->ic2eq;
    double v1 = s->a1 * s->ic1eq + s->a2 * v3;
    double v2 = s->ic2eq + s->a2 * s->ic1eq + s->a3 * v3;
    double ic1 = 2.0 * v1 - s->ic1eq;
    double ic2 = 2.0 * v2 - s->ic2eq;
    double y = s->m0 * v0 + s->m1 * v1 + s->m2 * v2;
    if (!isfinite(ic1) || !isfinite(ic2) || !isfinite(y)) {
        s->ic1eq = 0.0;
        s->ic2eq = 0.0;
        return 0.0;
    }
    s->ic1eq = fabs(ic1) < 1e-24 ? 0.0 : ic1;
    s->ic2eq = fabs(ic2) < 1e-24 ? 0.0 : ic2;
    return y;
}

/* ------------------------------------------------------------------ */
/* Dynamic Split-Band De-Esser (tracks shifted /s, sh/ dynamically)   */
/* When sib_db < 0: dynamically ducks harsh sibilant peaks up to      */
/* 1.5 * |sib_db| while leaving vowels untouched (plus gentle static  */
/* 0.3 * sib_db shelf). When sib_db >= 0: smooth static bell boost.   */
/* ------------------------------------------------------------------ */
typedef struct {
    SvfFilter sc_bp;   /* sidechain sibilance bandpass (5.5-9.5 kHz) */
    SvfFilter dyn_eq;  /* dynamic bell filter */
    double sib_env;
    double full_env;
    double gr_db;
    double cur_fc;
} DeEsser;

static inline void deesser_init(DeEsser *d, double sr) {
    memset(d, 0, sizeof(*d));
    d->cur_fc = 7200.0;
    svf_set_bandpass(&d->sc_bp, 7200.0, 1.4, sr);
    svf_set_bell(&d->dyn_eq, 7200.0, 1.5, 0.0, sr);
}

static inline void deesser_reset(DeEsser *d) {
    svf_reset(&d->sc_bp);
    svf_reset(&d->dyn_eq);
    d->sib_env = d->full_env = d->gr_db = 0.0;
}

static inline void deesser_block(DeEsser *d, double *buf, int n, double sib_db, double formant, int voice_mode, double sr) {
    /* Track shifted sibilant center (~7.2 kHz fem, ~6.4 kHz masc, scaled mildly with formant) */
    double base_fc = (voice_mode == 1) ? 6400.0 : 7200.0;
    double fc = base_fc * (0.5 + 0.5 * (formant < 0.75 ? 0.75 : (formant > 1.35 ? 1.35 : formant)));
    if (fc < 5200.0) fc = 5200.0;
    if (fc > 9500.0) fc = 9500.0;
    if (fabs(fc - d->cur_fc) > 40.0) {
        d->cur_fc = fc;
        svf_set_bandpass(&d->sc_bp, fc, 1.4, sr);
    }

    /* Process in 32-sample (~0.67 ms) sub-blocks so SVF bell gain ramps smoothly with zero block-edge zipper noise */
    const int SUB = 32;
    const double gr_alpha = 1.0 - exp(-(double)SUB / (0.009 * sr));

    if (sib_db >= -0.05) {
        double tgt_db = (fabs(sib_db) < 0.05) ? 0.0 : sib_db;
        if (fabs(tgt_db) < 0.05 && fabs(d->gr_db) < 0.02) {
            d->gr_db = 0.0;
            svf_reset(&d->dyn_eq);
            return;
        }
        for (int off = 0; off < n; off += SUB) {
            int cnt = (off + SUB <= n) ? SUB : (n - off);
            d->gr_db += gr_alpha * (tgt_db - d->gr_db);
            svf_set_bell(&d->dyn_eq, d->cur_fc, 1.5, d->gr_db, sr);
            for (int i = 0; i < cnt; i++) buf[off + i] = svf_run(&d->dyn_eq, buf[off + i]);
        }
        if (fabs(tgt_db) < 0.05 && fabs(d->gr_db) < 0.02) {
            d->gr_db = 0.0;
            svf_reset(&d->dyn_eq);
        }
        return;
    }

    /* Negative sib_db: track sibilant dominance and smoothly attenuate peaks per 32-sample sub-block */
    const double att = exp(-1.0 / (0.002 * sr));
    const double rel = exp(-1.0 / (0.045 * sr));
    for (int off = 0; off < n; off += SUB) {
        int cnt = (off + SUB <= n) ? SUB : (n - off);
        double max_ratio = 0.0;
        for (int i = 0; i < cnt; i++) {
            double x = buf[off + i];
            double sb = fabs(svf_run(&d->sc_bp, x));
            double af = fabs(x);
            double cs = (sb > d->sib_env) ? att : rel;
            double cf = (af > d->full_env) ? att : rel;
            d->sib_env = cs * d->sib_env + (1.0 - cs) * sb;
            d->full_env = cf * d->full_env + (1.0 - cf) * af;
            if (d->sib_env > 0.002) {
                double r = d->sib_env / (d->full_env + 1e-6);
                if (r > max_ratio) max_ratio = r;
            }
        }
        /* Sibilants typically have sib/full ratio > 0.22; vowels sit < 0.14 */
        double trig = (max_ratio - 0.18) / 0.24;
        if (trig < 0.0) trig = 0.0;
        if (trig > 1.0) trig = 1.0;
        double target_db = sib_db * (0.25 + 1.15 * trig);
        if (target_db < -12.0) target_db = -12.0;
        d->gr_db += gr_alpha * (target_db - d->gr_db);
        svf_set_bell(&d->dyn_eq, d->cur_fc, 1.5, d->gr_db, sr);
        for (int i = 0; i < cnt; i++) buf[off + i] = svf_run(&d->dyn_eq, buf[off + i]);
    }
}

/* ------------------------------------------------------------------ */
/* ITU-R BS.1770 K-Weighting Pre-Filter (48 kHz) for LUFS Leveller    */
/* ------------------------------------------------------------------ */
typedef struct {
    SvfFilter shelf; /* +4 dB high-shelf @ 1681 Hz */
    SvfFilter hpf;   /* 38 Hz 2nd-order RLB HPF */
} KWeight;

static inline void kw_init(KWeight *k, double sr) {
    memset(k, 0, sizeof(*k));
    svf_set_highshelf(&k->shelf, 1681.97, 0.7071, 4.0, sr);
    svf_set_highpass(&k->hpf, 38.135, 0.5003, sr);
}

static inline double kw_run(KWeight *k, double x) {
    return svf_run(&k->hpf, svf_run(&k->shelf, x));
}

/* ------------------------------------------------------------------ */
/* Clean Envelope True-Peak Limiter (0 ms extra latency, low-THD)     */
/* Uses 4x Catmull-Rom inter-sample peak estimation + smooth gain     */
/* reduction above -1.6 dBFS, catching -0.5 dBTP without tanh fuzz.   */
/* ------------------------------------------------------------------ */
typedef struct {
    double env;
    double x1, x2, x3; /* 4-point history for inter-sample peak estimate */
} PeakLimiter;

static inline void lim_init(PeakLimiter *l) {
    memset(l, 0, sizeof(*l));
    l->env = 1.0;
}

static inline double lim_run(PeakLimiter *l, double x, double ceil_lin, double rel_c) {
    if (!isfinite(x)) x = 0.0;
    if (!isfinite(l->env) || l->env <= 0.0 || l->env > 1.0) {
        l->env = 1.0;
        l->x1 = l->x2 = l->x3 = 0.0;
    }
    /* 4x Catmull-Rom inter-sample peak estimate across both (x2..x1) and (x1..x) at 0 extra latency */
    double mid_prev = 0.5625 * (l->x1 + l->x2) - 0.0625 * (x + l->x3);
    double x_next = 2.0 * x - l->x1;
    double mid_cur = 0.5625 * (x + l->x1) - 0.0625 * (l->x2 + x_next);
    double pk = fabs(x);
    double am1 = fabs(mid_prev), am2 = fabs(mid_cur);
    if (am1 > pk) pk = am1;
    if (am2 > pk) pk = am2;
    l->x3 = l->x2;
    l->x2 = l->x1;
    l->x1 = x;

    double knee = ceil_lin * 0.88;
    double tgt_g = 1.0;
    if (pk > knee) {
        /* Smooth gain target keeping output strictly <= ceil_lin */
        double span = ceil_lin - knee;
        double lim = knee + span * tanh((pk - knee) / span);
        tgt_g = lim / pk;
    }
    /* Instant downward attack on peaks, smooth exponential release (low THD!) */
    if (tgt_g < l->env) l->env = tgt_g;
    else l->env = rel_c * l->env + (1.0 - rel_c) * tgt_g;
    if (!isfinite(l->env) || l->env <= 0.0 || l->env > 1.0) l->env = 1.0;

    double y = x * l->env;
    if (!isfinite(y)) y = 0.0;
    else if (y > ceil_lin) y = ceil_lin;
    else if (y < -ceil_lin) y = -ceil_lin;
    return y;
}

/* ------------------------------------------------------------------ */
/* 32-Band Bark Pre/Post Spectrum Tracker (0 extra FFTs!)             */
/* ------------------------------------------------------------------ */
#define N3K0_SPEC_BANDS 32

typedef struct {
    float pre_db[N3K0_SPEC_BANDS];
    float post_db[N3K0_SPEC_BANDS];
} N3k0Spec;

static inline void n3k0_spec_init(N3k0Spec *sp) {
    for (int i = 0; i < N3K0_SPEC_BANDS; i++) {
        sp->pre_db[i] = -90.0f;
        sp->post_db[i] = -90.0f;
    }
}

/* Update 32 log-spaced bands (80 Hz .. 20 kHz) from a power spectrum of length nb */
static inline void n3k0_spec_update_band(float *dst_db, const double *pow_spec, int nb, double sr) {
    if (!dst_db || !pow_spec || nb <= 1 || sr <= 0.0) return;
    const double f_lo = 80.0, f_hi = 20000.0;
    const double ratio = pow(f_hi / f_lo, 1.0 / (double)N3K0_SPEC_BANDS);
    const double bin_hz = sr / (double)((nb - 1) * 2);
    double fl = f_lo;
    for (int b = 0; b < N3K0_SPEC_BANDS; b++) {
        double fh = fl * ratio;
        int k0 = (int)(fl / bin_hz);
        int k1 = (int)(fh / bin_hz);
        if (k0 < 1) k0 = 1;
        if (k0 >= nb) k0 = nb - 1;
        if (k1 < k0) k1 = k0;
        if (k1 >= nb) k1 = nb - 1;
        double sum = 0.0;
        for (int k = k0; k <= k1; k++) sum += pow_spec[k];
        double avg = sum / (double)(k1 - k0 + 1);
        double db = 10.0 * log10(avg + 1e-12) - 20.0 * log10((double)(nb - 1) * 0.5);
        if (!isfinite(db) || db < -90.0) db = -90.0;
        if (db > 0.0) db = 0.0;
        if (!isfinite(dst_db[b])) dst_db[b] = -90.0f;
        dst_db[b] = (float)(0.60 * dst_db[b] + 0.40 * db);
        fl = fh;
    }
}

/* ------------------------------------------------------------------ */
/* Shared 31-tap Kaiser(beta=5.0) 48 -> 16 kHz anti-aliasing FIR      */
/* 0-4 kHz: 0.0 dB | 6 kHz: -1.4 dB | 8 kHz: -12.3 dB | 12 kHz: -77.8 */
/* Linear phase (15-sample delay @ 48 kHz); shared by FlashSR & RVC.  */
/* ------------------------------------------------------------------ */
#define N3K0_AA_FIR_LEN 31
#define N3K0_AA_FIR_HALF 15

static const float N3K0_AA_TAPS_31[N3K0_AA_FIR_LEN] = {
    0.00077958f,  0.00097360f, -0.00091058f, -0.00452343f, -0.00583200f,  0.00000000f,
    0.01188009f,  0.01917431f,  0.00842730f, -0.02153792f, -0.04939346f, -0.03983250f,
    0.02998303f,  0.14555339f,  0.25515245f,  0.30021226f,  0.25515245f,  0.14555339f,
    0.02998303f, -0.03983250f, -0.04939346f, -0.02153792f,  0.00842730f,  0.01917431f,
    0.01188009f,  0.00000000f, -0.00583200f, -0.00452343f, -0.00091058f,  0.00097360f,
    0.00077958f,
};

#endif /* N3K0_DSP_MATH_H */
