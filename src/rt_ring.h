/* ------------------------------------------------------------------ */
/* Lock-Free Self-Healing SPSC Audio Ring Buffer (v3.0.2)              */
/*                                                                     */
/* Shared by Linux (Native PipeWire + PulseAudio Async) and Windows    */
/* (WASAPI) live I/O streams so latency can NEVER ratchet or stick     */
/* after CPU/GPU load spikes:                                          */
/*  - Capture consumer: silence-opportunistic tightening + immediate   */
/*    4 ms Hann-crossfade overrun splice on stalls.                    */
/*  - Playback / Monitor consumer:                                     */
/*      Tier 1: pitch-imperceptible ASRC (+/-0.2%) for crystal drift.  */
/*      Tier 2: silence-opportunistic instant snap (-45 dBFS) or       */
/*              6 ms Hann-crossfade splice on sustained stall backlog. */
/*      Underruns: soft 4 ms fade-out / fade-in (zero hard clicks).    */
/* ------------------------------------------------------------------ */
#ifndef N3K0_RT_RING_H
#define N3K0_RT_RING_H

#include <math.h>
#include <stdint.h>
#include <string.h>

#define RT_RING_CAP 16384u
#define RT_RING_MASK (RT_RING_CAP - 1u)
#define RT_XFADE_MAX 288u /* 6 ms @ 48 kHz */

typedef struct {
    float buf[RT_RING_CAP];
    uint32_t rpos;       /* atomic consumer cursor */
    uint32_t wpos;       /* atomic producer cursor */
    uint32_t recoveries;     /* atomic overrun/backlog recovery counter */
    uint32_t underruns;      /* atomic underrun counter */
    uint32_t producer_drops; /* atomic push overflow drop counter */
    /* Consumer-only state (touched exclusively by consumer thread) */
    double asrc_frac;
    double asrc_ratio;
    float asrc_prev;
    double fill_ema;
    unsigned excess_blocks;
    float last_out;
    double underrun_env;
    float xf_old[RT_XFADE_MAX];
    unsigned xf_pos;
    unsigned xf_len;
} RtRing;

static inline void rt_ring_reset(RtRing *r, double target_fill) {
    __atomic_store_n(&r->rpos, 0u, __ATOMIC_RELEASE);
    __atomic_store_n(&r->wpos, 0u, __ATOMIC_RELEASE);
    r->asrc_frac = 0.0;
    r->asrc_ratio = 1.0;
    r->asrc_prev = 0.0f;
    r->fill_ema = target_fill;
    r->excess_blocks = 0;
    r->last_out = 0.0f;
    r->underrun_env = 1.0;
    r->xf_pos = 0;
    r->xf_len = 0;
}

static inline void rt_ring_init(RtRing *r, double target_fill) {
    memset(r, 0, sizeof(*r));
    rt_ring_reset(r, target_fill);
}

/* Consumer-thread-only reset: drains queued samples by advancing rpos to wpos without touching wpos. */
static inline void rt_ring_consumer_discard(RtRing *r, double target_fill) {
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_ACQUIRE);
    __atomic_store_n(&r->rpos, wp, __ATOMIC_RELEASE);
    r->asrc_frac = 0.0;
    r->asrc_ratio = 1.0;
    r->asrc_prev = 0.0f;
    r->fill_ema = target_fill;
    r->excess_blocks = 0;
    r->last_out = 0.0f;
    r->underrun_env = 1.0;
    r->xf_pos = 0;
    r->xf_len = 0;
}

static inline unsigned rt_ring_count(const RtRing *r) {
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_ACQUIRE);
    uint32_t rp = __atomic_load_n(&r->rpos, __ATOMIC_ACQUIRE);
    return (unsigned)(wp - rp);
}

static inline unsigned rt_ring_push(RtRing *r, const float *src, unsigned n, unsigned max_keep) {
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_RELAXED);
    uint32_t rp = __atomic_load_n(&r->rpos, __ATOMIC_ACQUIRE);
    unsigned avail = (unsigned)(wp - rp);
    unsigned cap = (max_keep > 0u && max_keep < RT_RING_CAP) ? max_keep : (RT_RING_CAP - 1u);
    if (avail >= cap) {
        __atomic_fetch_add(&r->producer_drops, 1u, __ATOMIC_RELAXED);
        return 0u;
    }
    unsigned allow = cap - avail;
    if (n > allow) {
        __atomic_fetch_add(&r->producer_drops, 1u, __ATOMIC_RELAXED);
        n = allow;
    }
    for (unsigned i = 0; i < n; i++) r->buf[(wp + i) & RT_RING_MASK] = src[i];
    __atomic_store_n(&r->wpos, wp + n, __ATOMIC_RELEASE);
    return n;
}

static inline void rt_ring_push_zeros(RtRing *r, unsigned n, unsigned max_keep) {
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_RELAXED);
    uint32_t rp = __atomic_load_n(&r->rpos, __ATOMIC_ACQUIRE);
    unsigned avail = (unsigned)(wp - rp);
    unsigned cap = (max_keep > 0u && max_keep < RT_RING_CAP) ? max_keep : (RT_RING_CAP - 1u);
    if (avail >= cap) return;
    unsigned allow = cap - avail;
    if (n > allow) n = allow;
    for (unsigned i = 0; i < n; i++) r->buf[(wp + i) & RT_RING_MASK] = 0.0f;
    __atomic_store_n(&r->wpos, wp + n, __ATOMIC_RELEASE);
}

static inline double rt_ring_peek_rms(const RtRing *r, uint32_t rp, unsigned avail, unsigned win) {
    unsigned k = avail < win ? avail : win;
    if (k == 0u) return 0.0;
    double sq = 0.0;
    for (unsigned i = 0; i < k; i++) {
        double v = (double)r->buf[(rp + i) & RT_RING_MASK];
        sq += v * v;
    }
    return sqrt(sq / (double)k);
}

/* Capture-side consumer pop: immediately sheds post-stall backlog while keeping speech click-free.
 *  - target_fill: steady-state samples to leave in ring after a trim (e.g. 256 or 480)
 *  - high_water:  immediate crossfade-splice threshold (e.g. target_fill + 768)
 *  - is_silent:   1 if noise gate is currently closed (enables 100% inaudible opportunistic trim) */
static inline unsigned rt_ring_pop_cap(RtRing *r, float *dst, unsigned n, unsigned target_fill, unsigned high_water,
                                       int is_silent) {
    uint32_t rp = __atomic_load_n(&r->rpos, __ATOMIC_RELAXED);
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_ACQUIRE);
    unsigned avail = (unsigned)(wp - rp);
    if (target_fill < n) target_fill = n;
    if (high_water < target_fill + n) high_water = target_fill + n;

    if (avail > high_water) {
        /* Severe backlog from CPU stall: drop stale samples down to target_fill with 4 ms splice */
        unsigned drop = avail - target_fill;
        if (rt_ring_peek_rms(r, rp, avail, n) < 0.0056) {
            r->xf_pos = r->xf_len = 0;
        } else {
            unsigned xlen = 192u; /* 4 ms @ 48 kHz */
            if (xlen > avail) xlen = avail;
            if (xlen > RT_XFADE_MAX) xlen = RT_XFADE_MAX;
            for (unsigned i = 0; i < xlen; i++) r->xf_old[i] = r->buf[(rp + i) & RT_RING_MASK];
            r->xf_len = xlen;
            r->xf_pos = 0;
        }
        rp += drop;
        avail -= drop;
        r->fill_ema = (double)avail;
        __atomic_fetch_add(&r->recoveries, 1u, __ATOMIC_RELAXED);
    } else if (is_silent && avail > target_fill + n && rt_ring_peek_rms(r, rp, avail, n) < 0.0056) {
        /* Silence-opportunistic tightening: snap straight to target_fill with zero audible artifact */
        unsigned drop = avail - target_fill;
        rp += drop;
        avail -= drop;
        r->fill_ema = (double)avail;
    }

    unsigned got = avail < n ? avail : n;
    for (unsigned i = 0; i < got; i++) {
        float v = r->buf[(rp + i) & RT_RING_MASK];
        if (r->xf_pos < r->xf_len) {
            float t = (float)(r->xf_pos + 1u) / (float)(r->xf_len + 1u);
            float w = 0.5f - 0.5f * cosf(3.14159265f * t);
            v = (1.0f - w) * r->xf_old[r->xf_pos] + w * v;
            r->xf_pos++;
        }
        dst[i] = v;
    }
    __atomic_store_n(&r->rpos, rp + got, __ATOMIC_RELEASE);
    r->fill_ema += 0.05 * ((double)(avail - got) - r->fill_ema);
    return got;
}

/* Simple bounded pop (for AEC render reference ring). */
static inline unsigned rt_ring_pop_raw(RtRing *r, float *dst, unsigned n, unsigned max_avail, unsigned trim_to) {
    uint32_t rp = __atomic_load_n(&r->rpos, __ATOMIC_RELAXED);
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_ACQUIRE);
    unsigned avail = (unsigned)(wp - rp);
    if (avail > max_avail && max_avail > trim_to) {
        unsigned drop = avail - trim_to;
        rp += drop;
        avail -= drop;
    }
    unsigned got = avail < n ? avail : n;
    for (unsigned i = 0; i < got; i++) dst[i] = r->buf[(rp + i) & RT_RING_MASK];
    __atomic_store_n(&r->rpos, rp + got, __ATOMIC_RELEASE);
    return got;
}

/* Single-call per-callback stereo playback pop: updates excess_blocks, Tier-2 recovery, fill_ema,
 * and ASRC ONCE per audio callback regardless of PipeWire/WASAPI quantum size (prevents sub-chunk
 * sawtooth inflation and broken Tier-2 recovery at quanta >= 1024). */
static inline unsigned rt_ring_pop_play_stereo(RtRing *r, float *stereo_dst, unsigned n, float gain, double target_fill,
                                               unsigned soft_excess, unsigned hard_excess) {
    uint32_t rp = __atomic_load_n(&r->rpos, __ATOMIC_RELAXED);
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_ACQUIRE);
    unsigned avail = (unsigned)(wp - rp);
    double eff_target = target_fill > (double)n + 128.0 ? target_fill : (double)n + 128.0;
    unsigned tgt_u = (unsigned)eff_target;

    if (avail > tgt_u + soft_excess) {
        if (r->excess_blocks < 10000u) r->excess_blocks++;
    } else {
        r->excess_blocks = 0;
    }

    int immediate_splice = (avail > tgt_u + 2560u);
    unsigned sust_thr = n > 0u ? (7200u + n - 1u) / n : 28u;
    if (sust_thr < 2u) sust_thr = 2u;
    int sustained = (r->excess_blocks >= sust_thr);
    if (immediate_splice || sustained) {
        int quiet = (rt_ring_peek_rms(r, rp, avail, n > 256u ? n : 256u) < 0.0056);
        if (quiet || immediate_splice || avail > tgt_u + hard_excess) {
            unsigned drop = avail - tgt_u;
            if (quiet) {
                r->xf_pos = r->xf_len = 0;
            } else {
                unsigned xlen = RT_XFADE_MAX;
                if (xlen > avail) xlen = avail;
                for (unsigned i = 0; i < xlen; i++) r->xf_old[i] = r->buf[(rp + i) & RT_RING_MASK];
                r->xf_len = xlen;
                r->xf_pos = 0;
            }
            rp += drop;
            avail -= drop;
            if (drop > 0u) r->asrc_prev = r->buf[(rp - 1u) & RT_RING_MASK];
            r->asrc_frac = 0.0;
            r->asrc_ratio = 1.0;
            r->fill_ema = eff_target;
            r->excess_blocks = 0;
            __atomic_fetch_add(&r->recoveries, 1u, __ATOMIC_RELAXED);
        }
    }

    unsigned produced = 0;
    if (avail >= 2u) {
        double dt_scale = (double)n / 256.0;
        if (dt_scale > 4.0) dt_scale = 4.0;
        double ema_a = 1.0 - pow(0.98, dt_scale);
        r->fill_ema += ema_a * ((double)avail - r->fill_ema);
        double err = (r->fill_ema - eff_target) / 1024.0;
        double step = 1.0 + (err * 0.0020 < -0.0020 ? -0.0020 : (err * 0.0020 > 0.0020 ? 0.0020 : err * 0.0020));
        double ratio_a = 1.0 - pow(0.95, dt_scale);
        r->asrc_ratio += ratio_a * (step - r->asrc_ratio);

        while (produced < n) {
            unsigned adv = (unsigned)r->asrc_frac;
            if (adv >= avail) break;
            if (adv > 0u) {
                r->asrc_prev = r->buf[(rp + adv - 1u) & RT_RING_MASK];
                rp += adv;
                avail -= adv;
                r->asrc_frac -= (double)adv;
            }
            if (avail == 0u) break;
            float cur = r->buf[rp & RT_RING_MASK];
            float frac = (float)r->asrc_frac;
            float y = r->asrc_prev + frac * (cur - r->asrc_prev);
            r->asrc_frac += r->asrc_ratio;

            if (r->xf_pos < r->xf_len) {
                float t = (float)(r->xf_pos + 1u) / (float)(r->xf_len + 1u);
                float w = 0.5f - 0.5f * cosf(3.14159265f * t);
                y = (1.0f - w) * r->xf_old[r->xf_pos] + w * y;
                r->xf_pos++;
            }
            if (r->underrun_env < 1.0) {
                r->underrun_env += 1.0 / 192.0;
                if (r->underrun_env > 1.0) r->underrun_env = 1.0;
                y = (float)((double)y * r->underrun_env);
            }
            r->last_out = y;
            float ys = y * gain;
            stereo_dst[2u * produced] = ys;
            stereo_dst[2u * produced + 1u] = ys;
            produced++;
        }
    }

    __atomic_store_n(&r->rpos, rp, __ATOMIC_RELEASE);

    if (produced < n) {
        __atomic_fetch_add(&r->underruns, 1u, __ATOMIC_RELAXED);
        for (unsigned i = produced; i < n; i++) {
            float ys = 0.0f;
            if (r->underrun_env > 0.0) {
                r->underrun_env -= 1.0 / 192.0;
                if (r->underrun_env < 0.0) r->underrun_env = 0.0;
                ys = (float)((double)r->last_out * r->underrun_env) * gain;
            }
            stereo_dst[2u * i] = ys;
            stereo_dst[2u * i + 1u] = ys;
        }
    }
    return produced;
}

/* Single-call per-callback mono playback pop (used by Android bridge & resampled monitor paths):
 * updates excess_blocks, Tier-2 recovery, fill_ema, and ASRC ONCE per callback with zero stereo waste. */
static inline unsigned rt_ring_pop_play_mono(RtRing *r, float *mono_dst, unsigned n, float gain, double target_fill,
                                             unsigned soft_excess, unsigned hard_excess) {
    uint32_t rp = __atomic_load_n(&r->rpos, __ATOMIC_RELAXED);
    uint32_t wp = __atomic_load_n(&r->wpos, __ATOMIC_ACQUIRE);
    unsigned avail = (unsigned)(wp - rp);
    double eff_target = target_fill > (double)n + 128.0 ? target_fill : (double)n + 128.0;
    unsigned tgt_u = (unsigned)eff_target;

    if (avail > tgt_u + soft_excess) {
        if (r->excess_blocks < 10000u) r->excess_blocks++;
    } else {
        r->excess_blocks = 0;
    }

    int immediate_splice = (avail > tgt_u + 2560u);
    unsigned sust_thr = n > 0u ? (7200u + n - 1u) / n : 28u;
    if (sust_thr < 2u) sust_thr = 2u;
    int sustained = (r->excess_blocks >= sust_thr);
    if (immediate_splice || sustained) {
        int quiet = (rt_ring_peek_rms(r, rp, avail, n > 256u ? n : 256u) < 0.0056);
        if (quiet || immediate_splice || avail > tgt_u + hard_excess) {
            unsigned drop = avail - tgt_u;
            if (quiet) {
                r->xf_pos = r->xf_len = 0;
            } else {
                unsigned xlen = RT_XFADE_MAX;
                if (xlen > avail) xlen = avail;
                for (unsigned i = 0; i < xlen; i++) r->xf_old[i] = r->buf[(rp + i) & RT_RING_MASK];
                r->xf_len = xlen;
                r->xf_pos = 0;
            }
            rp += drop;
            avail -= drop;
            if (drop > 0u) r->asrc_prev = r->buf[(rp - 1u) & RT_RING_MASK];
            r->asrc_frac = 0.0;
            r->asrc_ratio = 1.0;
            r->fill_ema = eff_target;
            r->excess_blocks = 0;
            __atomic_fetch_add(&r->recoveries, 1u, __ATOMIC_RELAXED);
        }
    }

    unsigned produced = 0;
    if (avail >= 2u) {
        double dt_scale = (double)n / 256.0;
        if (dt_scale > 4.0) dt_scale = 4.0;
        double ema_a = 1.0 - pow(0.98, dt_scale);
        r->fill_ema += ema_a * ((double)avail - r->fill_ema);
        double err = (r->fill_ema - eff_target) / 1024.0;
        double step = 1.0 + (err * 0.0020 < -0.0020 ? -0.0020 : (err * 0.0020 > 0.0020 ? 0.0020 : err * 0.0020));
        double ratio_a = 1.0 - pow(0.95, dt_scale);
        r->asrc_ratio += ratio_a * (step - r->asrc_ratio);

        while (produced < n) {
            unsigned adv = (unsigned)r->asrc_frac;
            if (adv >= avail) break;
            if (adv > 0u) {
                r->asrc_prev = r->buf[(rp + adv - 1u) & RT_RING_MASK];
                rp += adv;
                avail -= adv;
                r->asrc_frac -= (double)adv;
            }
            if (avail == 0u) break;
            float cur = r->buf[rp & RT_RING_MASK];
            float frac = (float)r->asrc_frac;
            float y = r->asrc_prev + frac * (cur - r->asrc_prev);
            r->asrc_frac += r->asrc_ratio;

            if (r->xf_pos < r->xf_len) {
                float t = (float)(r->xf_pos + 1u) / (float)(r->xf_len + 1u);
                float w = 0.5f - 0.5f * cosf(3.14159265f * t);
                y = (1.0f - w) * r->xf_old[r->xf_pos] + w * y;
                r->xf_pos++;
            }
            if (r->underrun_env < 1.0) {
                r->underrun_env += 1.0 / 192.0;
                if (r->underrun_env > 1.0) r->underrun_env = 1.0;
                y = (float)((double)y * r->underrun_env);
            }
            r->last_out = y;
            mono_dst[produced++] = y * gain;
        }
    }

    __atomic_store_n(&r->rpos, rp, __ATOMIC_RELEASE);

    if (produced < n) {
        __atomic_fetch_add(&r->underruns, 1u, __ATOMIC_RELAXED);
        for (unsigned i = produced; i < n; i++) {
            float ys = 0.0f;
            if (r->underrun_env > 0.0) {
                r->underrun_env -= 1.0 / 192.0;
                if (r->underrun_env < 0.0) r->underrun_env = 0.0;
                ys = (float)((double)r->last_out * r->underrun_env) * gain;
            }
            mono_dst[i] = ys;
        }
    }
    return produced;
}

#endif /* N3K0_RT_RING_H */
