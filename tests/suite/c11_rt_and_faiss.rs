//! C11 unit & fuzz/boundary harness for `src/rt_ring.h` and the native FAISS / NumPy
//! feature index loader + IVF Voronoi search in `src/rvc_engine.h`.
//!
//! Compiles a small standalone C11 binary against the real headers under `-Wall -Wextra -Werror`
//! (skipping cleanly only if no GNU/Clang C compiler is installed on PATH) and executes every
//! deterministic invariant and adversarial malformed-input case.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::common::{repo_root, TempDir};

const C_HARNESS: &str = r#"
#include <assert.h>
#include <math.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef __linux__
#include <signal.h>
#include <sys/time.h>
#endif

#include "n3k0_log.h"
#include "n3k0_wake.h"
#include "rt_ring.h"
#include "rvc_engine.h"

void n3k0_log_set_cb(N3k0LogFn fn, void *user) { (void)fn; (void)user; }
void n3k0_log_set_thread_suppress(int suppress) { (void)suppress; }
void n3k0_logf(int level, const char *fmt, ...) {
    (void)level;
    (void)fmt;
}

static void fail(const char *msg, int line) {
    fprintf(stderr, "FAIL (line %d): %s\n", line, msg);
    exit(1);
}
#define CHECK(cond) do { if (!(cond)) fail(#cond, __LINE__); } while (0)

/* ========================================================================= */
/* Part 1: rt_ring.h SPSC self-healing ring buffer invariants                */
/* ========================================================================= */

static void test_rt_ring_fifo_multi_wrap(void) {
    RtRing r;
    rt_ring_init(&r, 256.0);
    const unsigned total = 40000u; /* > 2.4x RT_RING_CAP (16384) */
    unsigned pushed = 0u, popped = 0u;
    float in_buf[313], out_buf[211];
    while (popped < total) {
        if (pushed < total && rt_ring_count(&r) < 4096u) {
            unsigned n = total - pushed;
            if (n > 313u) n = 313u;
            for (unsigned i = 0; i < n; i++) in_buf[i] = (float)(pushed + i) * 0.0001f;
            unsigned w = rt_ring_push(&r, in_buf, n, 8192u);
            CHECK(w == n);
            pushed += w;
        }
        unsigned avail = rt_ring_count(&r);
        if (avail > 0u) {
            unsigned want = avail < 211u ? avail : 211u;
            unsigned got = rt_ring_pop_cap(&r, out_buf, want, 4096u, 8192u, 0);
            CHECK(got == want);
            for (unsigned i = 0; i < got; i++) {
                float exp_v = (float)(popped + i) * 0.0001f;
                CHECK(fabsf(out_buf[i] - exp_v) < 1e-6f);
            }
            popped += got;
        }
    }
    CHECK(rt_ring_count(&r) == 0u);
    CHECK(r.recoveries == 0u);
    CHECK(r.underruns == 0u);
    CHECK(r.producer_drops == 0u);
}

static void test_rt_ring_uint32_wraparound(void) {
    RtRing r;
    rt_ring_init(&r, 256.0);
    /* Start 2048 samples before UINT32_MAX so cursors cross 0xFFFFFFFF -> 0x00000000 */
    const uint32_t start = 0xFFFFF800u;
    __atomic_store_n(&r.rpos, start, __ATOMIC_RELEASE);
    __atomic_store_n(&r.wpos, start, __ATOMIC_RELEASE);

    float in_buf[512], out_buf[512];
    for (unsigned blk = 0; blk < 16u; blk++) {
        for (unsigned i = 0; i < 512u; i++) in_buf[i] = (float)(blk * 512u + i) * 0.001f;
        CHECK(rt_ring_push(&r, in_buf, 512u, 4096u) == 512u);
        CHECK(rt_ring_count(&r) == 512u);
        CHECK(rt_ring_pop_raw(&r, out_buf, 512u, 4096u, 512u) == 512u);
        for (unsigned i = 0; i < 512u; i++) {
            float exp_v = (float)(blk * 512u + i) * 0.001f;
            CHECK(fabsf(out_buf[i] - exp_v) < 1e-6f);
        }
    }
    /* Confirm wpos actually wrapped past zero */
    CHECK(__atomic_load_n(&r.wpos, __ATOMIC_ACQUIRE) < start);
    CHECK(rt_ring_count(&r) == 0u);
}

static void test_rt_ring_producer_overflow_cap(void) {
    RtRing r;
    rt_ring_init(&r, 128.0);
    float ones[300];
    for (unsigned i = 0; i < 300u; i++) ones[i] = 0.25f;
    CHECK(rt_ring_push(&r, ones, 300u, 512u) == 300u);
    CHECK(r.producer_drops == 0u);
    /* Next push partially fits (212 remaining) -> clamps and increments producer_drops */
    CHECK(rt_ring_push(&r, ones, 300u, 512u) == 212u);
    CHECK(r.producer_drops == 1u);
    CHECK(rt_ring_count(&r) == 512u);
    /* Full ring -> returns 0 and increments producer_drops */
    CHECK(rt_ring_push(&r, ones, 64u, 512u) == 0u);
    CHECK(r.producer_drops == 2u);
    /* Consumer discard clears count without moving wpos */
    uint32_t wp_before = __atomic_load_n(&r.wpos, __ATOMIC_ACQUIRE);
    rt_ring_consumer_discard(&r, 128.0);
    CHECK(rt_ring_count(&r) == 0u);
    CHECK(__atomic_load_n(&r.wpos, __ATOMIC_ACQUIRE) == wp_before);
}

static void test_rt_ring_capture_overrun_and_silence_trim(void) {
    RtRing r;
    rt_ring_init(&r, 256.0);
    float loud[2048];
    for (unsigned i = 0; i < 2048u; i++) {
        loud[i] = 0.5f * sinf(2.0f * 3.14159265f * 440.0f * (float)i / 48000.0f);
    }
    CHECK(rt_ring_push(&r, loud, 2048u, 4096u) == 2048u);
    float dst[256];
    /* avail=2048 > high_water=768 -> immediate 4 ms Hann crossfade splice down to target_fill=256 */
    unsigned got = rt_ring_pop_cap(&r, dst, 256u, 256u, 768u, 0);
    CHECK(got == 256u);
    CHECK(r.recoveries == 1u);
    CHECK(rt_ring_count(&r) == 0u);
    for (unsigned i = 0; i < got; i++) {
        CHECK(isfinite(dst[i]));
        CHECK(fabsf(dst[i]) <= 0.6f);
    }

    /* Silence-opportunistic tightening: avail=1024, high_water=2048, is_silent=1 */
    rt_ring_init(&r, 256.0);
    float quiet[1024];
    for (unsigned i = 0; i < 1024u; i++) quiet[i] = 0.0002f;
    CHECK(rt_ring_push(&r, quiet, 1024u, 4096u) == 1024u);
    got = rt_ring_pop_cap(&r, dst, 256u, 256u, 2048u, 1);
    CHECK(got == 256u);
    CHECK(r.recoveries == 0u);
    CHECK(rt_ring_count(&r) == 0u);
}

static void test_rt_ring_playback_underrun_and_asrc(void) {
    RtRing r;
    rt_ring_init(&r, 512.0);
    float tone[512];
    for (unsigned i = 0; i < 512u; i++) tone[i] = 0.4f;
    CHECK(rt_ring_push(&r, tone, 512u, 8192u) == 512u);

    float stereo[512]; /* 256 stereo frames */
    unsigned p1 = rt_ring_pop_play_stereo(&r, stereo, 256u, 1.0f, 512.0, 512u, 1536u);
    CHECK(p1 == 256u);
    CHECK(r.underruns == 0u);

    /* Drain remaining and force underrun -> soft 4 ms fade-out (zero hard clicks) */
    (void)rt_ring_pop_play_stereo(&r, stereo, 256u, 1.0f, 512.0, 512u, 1536u);
    unsigned p_u = rt_ring_pop_play_stereo(&r, stereo, 256u, 1.0f, 512.0, 512u, 1536u);
    CHECK(p_u < 256u);
    CHECK(r.underruns >= 1u);
    CHECK(r.underrun_env < 0.05);
    float prev = stereo[0];
    for (unsigned i = 0; i < 256u; i++) {
        float l = stereo[2u * i], rr = stereo[2u * i + 1u];
        CHECK(isfinite(l) && isfinite(rr));
        CHECK(fabsf(l - rr) < 1e-7f);
        CHECK(fabsf(l - prev) < 0.05f); /* smooth fade, no step click */
        prev = l;
    }

    /* Refill and verify smooth fade-in back to 1.0 */
    CHECK(rt_ring_push(&r, tone, 512u, 8192u) == 512u);
    CHECK(rt_ring_push(&r, tone, 512u, 8192u) == 512u);
    unsigned p_rec = rt_ring_pop_play_stereo(&r, stereo, 256u, 1.0f, 512.0, 512u, 1536u);
    CHECK(p_rec == 256u);
    CHECK(r.underrun_env > 0.99);

    /* ASRC drift convergence: hold fill gently above target_fill (512) without tripping immediate_splice */
    rt_ring_init(&r, 512.0);
    rt_ring_push_zeros(&r, 900u, 8192u);
    for (int blk = 0; blk < 60; blk++) {
        CHECK(rt_ring_push(&r, tone, 256u, 8192u) == 256u);
        (void)rt_ring_pop_play_stereo(&r, stereo, 256u, 1.0f, 512.0, 1200u, 2000u);
        CHECK(r.asrc_ratio >= 0.9979 && r.asrc_ratio <= 1.0021);
    }
    CHECK(r.asrc_ratio > 1.0001);

    /* Immediate Tier-2 splice when severe backlog (> eff_target + 2560) builds up */
    float loud[4096];
    for (unsigned i = 0; i < 4096u; i++) loud[i] = 0.35f * sinf(0.05f * (float)i);
    CHECK(rt_ring_push(&r, loud, 4096u, 12000u) == 4096u);
    unsigned p_sp = rt_ring_pop_play_stereo(&r, stereo, 256u, 1.0f, 512.0, 512u, 1536u);
    CHECK(p_sp == 256u);
    CHECK(r.recoveries >= 1u);
    for (unsigned i = 0; i < 512u; i++) CHECK(isfinite(stereo[i]));
}

/* ========================================================================= */
/* Part 2: FAISS (.index) & NumPy (.npy) parser fuzz + IVF Voronoi tests     */
/* ========================================================================= */

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
} ByteBuf;

static void bb_init(ByteBuf *b) {
    b->data = NULL;
    b->len = 0;
    b->cap = 0;
}
static void bb_free(ByteBuf *b) {
    free(b->data);
    b->data = NULL;
    b->len = b->cap = 0;
}
static void bb_append(ByteBuf *b, const void *src, size_t n) {
    if (b->len + n > b->cap) {
        size_t ncap = b->cap ? b->cap * 2u : 256u;
        while (ncap < b->len + n) ncap *= 2u;
        uint8_t *nd = (uint8_t *)realloc(b->data, ncap);
        CHECK(nd != NULL);
        b->data = nd;
        b->cap = ncap;
    }
    memcpy(b->data + b->len, src, n);
    b->len += n;
}
static void bb_u8(ByteBuf *b, uint8_t v)   { bb_append(b, &v, 1); }
static void bb_u16(ByteBuf *b, uint16_t v) { bb_append(b, &v, 2); }
static void bb_i32(ByteBuf *b, int32_t v)  { bb_append(b, &v, 4); }
static void bb_u32(ByteBuf *b, uint32_t v) { bb_append(b, &v, 4); }
static void bb_i64(ByteBuf *b, int64_t v)  { bb_append(b, &v, 8); }
static void bb_u64(ByteBuf *b, uint64_t v) { bb_append(b, &v, 8); }
static void bb_f32(ByteBuf *b, float v)    { bb_append(b, &v, 4); }

static void write_file_bytes(const char *path, const void *data, size_t len) {
    FILE *fp = fopen(path, "wb");
    CHECK(fp != NULL);
    if (len > 0) CHECK(fwrite(data, 1, len, fp) == len);
    fclose(fp);
}

static void bb_write_flat(ByteBuf *b, const char fourcc[4], int32_t d, int64_t ntotal,
                          int32_t metric, const float *vecs, uint64_t nfloats_override, int truncate_vecs) {
    bb_append(b, fourcc, 4);
    bb_i32(b, d);
    bb_i64(b, ntotal);
    bb_i64(b, 0); /* dummy1 */
    bb_i64(b, 0); /* dummy2 */
    bb_u8(b, 1);  /* is_trained */
    bb_i32(b, metric);
    uint64_t nf = nfloats_override != UINT64_MAX ? nfloats_override : (uint64_t)ntotal * (uint64_t)d;
    bb_u64(b, nf);
    if (vecs && ntotal > 0 && d > 0) {
        size_t count = (size_t)ntotal * (size_t)d;
        if (truncate_vecs && count > 2u) count -= 2u;
        bb_append(b, vecs, count * sizeof(float));
    }
}

static void assert_load_rejected(const char *dir, const char *name, const void *data, size_t len, int expect_dim) {
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s", dir, name);
    write_file_bytes(path, data, len);
    RvcEngine eng;
    memset(&eng, 0, sizeof(eng));
    eng.vec_dim = expect_dim;
    int ok = rvc_load_npy_index(&eng, path, expect_dim);
    if (ok != 0) {
        fprintf(stderr, "Expected rejection for malformed case '%s', but loader returned 1!\n", name);
        exit(1);
    }
    CHECK(eng.idx_raw == NULL);
    CHECK(eng.idx_norm == NULL);
    CHECK(eng.idx_centroids == NULL);
    CHECK(eng.idx_ivf_offsets == NULL);
    CHECK(eng.idx_ivf_counts == NULL);
    CHECK(eng.idx_rows == 0);
}

static void test_malformed_faiss_and_npy(const char *dir) {
    const int D = 8;
    float vecs[16] = {1,0,0,0,0,0,0,0, 0,1,0,0,0,0,0,0};

    /* 1-3: empty, tiny, unknown magic */
    assert_load_rejected(dir, "01_empty.index", "", 0, D);
    assert_load_rejected(dir, "02_tiny.index", "IxF", 3, D);
    char junk[64]; memset(junk, 'X', sizeof(junk));
    assert_load_rejected(dir, "03_junk.index", junk, sizeof(junk), D);

    /* Non-existent path */
    {
        RvcEngine eng;
        memset(&eng, 0, sizeof(eng));
        CHECK(rvc_load_npy_index(&eng, "/nonexistent/path/missing_n3k0.index", D) == 0);
    }

    /* 4-10: malformed IxF2 Flat indexes */
    {
        ByteBuf b; bb_init(&b);
        bb_append(&b, "IxF2", 4); bb_i32(&b, 8); bb_i64(&b, 2);
        assert_load_rejected(dir, "04_flat_trunc_hdr.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", 4, 2, 1, vecs, UINT64_MAX, 0);
        assert_load_rejected(dir, "05_flat_wrong_dim.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", 0, 2, 1, NULL, 0, 0);
        assert_load_rejected(dir, "06a_flat_dim_zero.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", -1, 2, 1, NULL, 0, 0);
        assert_load_rejected(dir, "06b_flat_dim_neg.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", 999999, 1, 1, NULL, 999999, 0);
        assert_load_rejected(dir, "06c_flat_dim_huge.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", D, 0, 1, NULL, 0, 0);
        assert_load_rejected(dir, "07_flat_ntotal_zero.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", D, 60000000LL, 1, NULL, 60000000ULL * (uint64_t)D, 0);
        assert_load_rejected(dir, "08_flat_ntotal_huge.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", D, 2, 1, vecs, 999ULL, 0);
        assert_load_rejected(dir, "09_flat_nfloats_mismatch.index", b.data, b.len, D);
        bb_free(&b);
    }
    {
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", D, 2, 1, vecs, UINT64_MAX, 1);
        assert_load_rejected(dir, "10_flat_trunc_body.index", b.data, b.len, D);
        bb_free(&b);
    }

    /* 11-20: malformed IwFl IVFFlat indexes */
    {
        ByteBuf b; bb_init(&b);
        bb_append(&b, "IwFl", 4); bb_i32(&b, D); bb_i64(&b, 4);
        assert_load_rejected(dir, "11_ivf_trunc_hdr.index", b.data, b.len, D);
        bb_free(&b);
    }
    for (int tc = 0; tc < 9; tc++) {
        ByteBuf b; bb_init(&b);
        int64_t nlist = (tc == 0) ? 0 : (tc == 1 ? 2000000 : 2);
        bb_append(&b, "IwFl", 4);
        bb_i32(&b, D);
        bb_i64(&b, 2);   /* ntotal */
        bb_i64(&b, 0); bb_i64(&b, 0);
        bb_u8(&b, 1);
        bb_i32(&b, 1);   /* metric L2 */
        bb_i64(&b, nlist);
        bb_i64(&b, 2);   /* nprobe */
        if (tc == 2) {
            bb_append(&b, "BADQ", 4);
        } else {
            bb_write_flat(&b, "IxF2", D, 2, 1, vecs, UINT64_MAX, 0);
        }
        /* DirectMap */
        if (tc == 3) {
            bb_u8(&b, 0);
            bb_u64(&b, UINT64_MAX); /* overflow guard in rvc_skip_bytes */
        } else if (tc == 4) {
            bb_u8(&b, 2);
            bb_u64(&b, 0);
            bb_u64(&b, 100000000ULL); /* ht_sz past EOF */
        } else {
            bb_u8(&b, 0);
            bb_u64(&b, 0);
        }
        /* ArrayInvertedLists */
        if (tc == 5) {
            bb_append(&b, "xxxx", 4);
            bb_i64(&b, 2); bb_i64(&b, (int64_t)D * 4); bb_append(&b, "full", 4);
        } else if (tc == 6) {
            bb_append(&b, "ilar", 4);
            bb_i64(&b, 2); bb_i64(&b, (int64_t)D * 2); /* wrong code_size */
            bb_append(&b, "full", 4);
        } else if (tc == 7) {
            bb_append(&b, "ilar", 4);
            bb_i64(&b, 2); bb_i64(&b, (int64_t)D * 4);
            bb_append(&b, "sprs", 4);
            bb_u64(&b, 3); /* odd np -> invalid */
        } else if (tc == 8) {
            bb_append(&b, "ilar", 4);
            bb_i64(&b, 2); bb_i64(&b, (int64_t)D * 4);
            bb_append(&b, "full", 4);
            bb_u64(&b, 2);
            bb_u64(&b, 2); bb_u64(&b, 0);
            /* Only write 1 vector instead of 2 (truncated payload) */
            bb_append( &b, vecs, (size_t)D * sizeof(float) );
        }
        char nm[64];
        snprintf(nm, sizeof(nm), "12_ivf_bad_%d.index", tc);
        assert_load_rejected(dir, nm, b.data, b.len, D);
        bb_free(&b);
    }

    /* 21: malformed .npy cases */
    {
        /* bad major version */
        uint8_t raw[16] = { 0x93, 'N', 'U', 'M', 'P', 'Y', 9, 0, 16, 0, 0, 0, 0, 0, 0, 0 };
        assert_load_rejected(dir, "21a_npy_bad_ver.npy", raw, sizeof(raw), D);
    }
    {
        /* fortran_order: True */
        const char *hdr = "{'descr': '<f4', 'fortran_order': True, 'shape': (2, 8), }";
        ByteBuf b; bb_init(&b);
        bb_append(&b, "\x93NUMPY", 6); bb_u8(&b, 1); bb_u8(&b, 0); bb_u16(&b, (uint16_t)strlen(hdr));
        bb_append(&b, hdr, strlen(hdr));
        bb_append(&b, vecs, sizeof(vecs));
        assert_load_rejected(dir, "21b_npy_fortran.npy", b.data, b.len, D);
        bb_free(&b);
    }
    {
        /* unsupported dtype <f8 */
        const char *hdr = "{'descr': '<f8', 'fortran_order': False, 'shape': (2, 8), }";
        ByteBuf b; bb_init(&b);
        bb_append(&b, "\x93NUMPY", 6); bb_u8(&b, 1); bb_u8(&b, 0); bb_u16(&b, (uint16_t)strlen(hdr));
        bb_append(&b, hdr, strlen(hdr));
        bb_append(&b, vecs, sizeof(vecs));
        assert_load_rejected(dir, "21c_npy_f64.npy", b.data, b.len, D);
        bb_free(&b);
    }
    {
        /* truncated float body */
        const char *hdr = "{'descr': '<f4', 'fortran_order': False, 'shape': (4, 8), }";
        ByteBuf b; bb_init(&b);
        bb_append(&b, "\x93NUMPY", 6); bb_u8(&b, 1); bb_u8(&b, 0); bb_u16(&b, (uint16_t)strlen(hdr));
        bb_append(&b, hdr, strlen(hdr));
        bb_append(&b, vecs, sizeof(vecs)); /* only 2 rows instead of 4 */
        assert_load_rejected(dir, "21d_npy_trunc.npy", b.data, b.len, D);
        bb_free(&b);
    }
    {
        /* shape col mismatch */
        const char *hdr = "{'descr': '<f4', 'fortran_order': False, 'shape': (2, 7), }";
        ByteBuf b; bb_init(&b);
        bb_append(&b, "\x93NUMPY", 6); bb_u8(&b, 1); bb_u8(&b, 0); bb_u16(&b, (uint16_t)strlen(hdr));
        bb_append(&b, hdr, strlen(hdr));
        bb_append(&b, vecs, sizeof(vecs));
        assert_load_rejected(dir, "21e_npy_dim_mismatch.npy", b.data, b.len, D);
        bb_free(&b);
    }
}

static void build_valid_ivf(ByteBuf *b, int32_t d, int32_t metric, int use_sparse) {
    /* 4 orthogonal clusters in R^8, 2 vectors per cluster (cluster 1 empty in sparse variant) */
    float centroids[4 * 8] = {
        1, 0, 0, 0,  0, 0, 0, 0,
        0, 1, 0, 0,  0, 0, 0, 0,
        0, 0, 1, 0,  0, 0, 0, 0,
        0, 0, 0, 1,  0, 0, 0, 0,
    };
    /* Inject a NaN into cluster 0 centroid dim 7 to verify centroid sanitization */
    centroids[7] = NAN;

    float c0[2 * 8] = { 1.0f, 0.05f, 0, 0, 0, 0, 0, INFINITY,  0.98f, -0.05f, 0, 0, 0, 0, 0, 0 };
    float c1[1 * 8] = { 0, 1.0f, 0, 0, 0, 0, 0, 0 };
    float c2[2 * 8] = { 0, 0, 1.0f, 0.02f, 0, 0, 0, 0,         0, 0, 0.99f, -0.02f, 0, 0, 0, 0 };
    float c3[1 * 8] = { 0, 0, 0, 1.0f, 0, 0, 0, 0 };

    uint64_t sz[4] = { 2, use_sparse ? 0u : 1u, 2, 1 };
    int64_t ntotal = (int64_t)(sz[0] + sz[1] + sz[2] + sz[3]);

    bb_append(b, "IwFl", 4);
    bb_i32(b, d);
    bb_i64(b, ntotal);
    bb_i64(b, 0); bb_i64(b, 0);
    bb_u8(b, 1);
    bb_i32(b, metric);
    bb_i64(b, 4); /* nlist */
    bb_i64(b, 2); /* nprobe */

    bb_write_flat(b, "IxF2", d, 4, metric, centroids, UINT64_MAX, 0);

    /* DirectMap type=2 with 1 hashtable pair to exercise both array + hashtable skip */
    bb_u8(b, 2);
    bb_u64(b, 1);
    bb_i64(b, 42);
    bb_u64(b, 1);
    bb_i64(b, 7); bb_i64(b, 99);

    bb_append(b, "ilar", 4);
    bb_i64(b, 4);
    bb_i64(b, (int64_t)d * (int64_t)sizeof(float));
    if (use_sparse) {
        bb_append(b, "sprs", 4);
        bb_u64(b, 6); /* 3 (lid, sz) pairs */
        bb_u64(b, 0); bb_u64(b, sz[0]);
        bb_u64(b, 2); bb_u64(b, sz[2]);
        bb_u64(b, 3); bb_u64(b, sz[3]);
    } else {
        bb_append(b, "full", 4);
        bb_u64(b, 4);
        for (int i = 0; i < 4; i++) bb_u64(b, sz[i]);
    }

    const float *lists[4] = { c0, c1, c2, c3 };
    for (int l = 0; l < 4; l++) {
        if (sz[l] == 0) continue;
        bb_append(b, lists[l], (size_t)sz[l] * (size_t)d * sizeof(float));
        for (uint64_t j = 0; j < sz[l]; j++) bb_i64(b, (int64_t)(l * 100 + (int)j));
    }
}

static void test_valid_faiss_and_voronoi_retrieval(const char *dir) {
    const int D = 8;
    char path[1024];

    /* 1. Valid IxF2 flat index with NaN/Inf sanitization */
    {
        float vecs[2 * 8] = {
            1.0f, 0.0f, NAN, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f,
            0.0f, 1.0f, 0.0f, INFINITY, 0.0f, 0.0f, 0.0f, 0.0f
        };
        ByteBuf b; bb_init(&b);
        bb_write_flat(&b, "IxF2", D, 2, 1, vecs, UINT64_MAX, 0);
        snprintf(path, sizeof(path), "%s/valid_flat.index", dir);
        write_file_bytes(path, b.data, b.len);
        bb_free(&b);

        RvcEngine eng;
        memset(&eng, 0, sizeof(eng));
        eng.vec_dim = D;
        CHECK(rvc_load_npy_index(&eng, path, D) == 1);
        CHECK(eng.idx_rows == 2);
        CHECK(eng.idx_ivf_nlist == 0);
        for (int i = 0; i < 2 * D; i++) {
            CHECK(isfinite(eng.idx_raw[i]));
            CHECK(isfinite(eng.idx_norm[i]));
        }
        rvc_free_index(&eng);
    }

    /* 2. Valid IwFl IVFFlat (L2 full + IP sparse) + rvc_apply_index Voronoi retrieval */
    for (int mode = 0; mode < 2; mode++) {
        int metric = (mode == 0) ? 1 : 0;
        int sparse = (mode == 1);
        ByteBuf b; bb_init(&b);
        build_valid_ivf(&b, D, metric, sparse);
        snprintf(path, sizeof(path), "%s/valid_ivf_%d.index", dir, mode);
        write_file_bytes(path, b.data, b.len);
        bb_free(&b);

        RvcEngine eng;
        memset(&eng, 0, sizeof(eng));
        eng.vec_dim = D;
        CHECK(rvc_load_npy_index(&eng, path, D) == 1);
        CHECK(eng.idx_ivf_nlist == 4);
        CHECK(eng.idx_centroids != NULL);
        CHECK(eng.idx_ivf_offsets != NULL);
        CHECK(eng.idx_ivf_counts != NULL);
        CHECK(eng.idx_ivf_metric == metric);
        CHECK(eng.idx_rows == (sparse ? 5 : 6));
        for (int i = 0; i < 4 * D; i++) CHECK(isfinite(eng.idx_centroids[i]));

        /* Frame 0 & 1: identical voiced query near cluster 2 (tests duplicate-frame reuse)
         * Frame 2: unvoiced query with protect=0.5 -> rate scales to 0 (remains unchanged!) */
        float feats[3 * 8] = {
            0.05f, 0.05f, 0.85f, 0.15f, 0.0f, 0.0f, 0.0f, 0.0f,
            0.05f, 0.05f, 0.85f, 0.15f, 0.0f, 0.0f, 0.0f, 0.0f,
            0.05f, 0.05f, 0.85f, 0.15f, 0.0f, 0.0f, 0.0f, 0.0f,
        };
        float f0[3] = { 210.0f, 210.0f, 0.0f };
        rvc_apply_index(&eng, feats, f0, 3, 0, 0.9, 0.5);

        /* Voiced frames pulled sharply toward cluster 2 ([0,0,~1,0,...]) */
        CHECK(feats[2] > 0.94f);
        CHECK(feats[0] < 0.02f);
        for (int d = 0; d < D; d++) {
            CHECK(isfinite(feats[d]));
            CHECK(fabsf(feats[d] - feats[D + d]) < 1e-6f); /* exact duplicate reuse */
        }
        /* Unvoiced frame completely protected when protect == 0.5 */
        CHECK(fabsf(feats[2 * D + 2] - 0.85f) < 1e-6f);
        CHECK(fabsf(feats[2 * D + 0] - 0.05f) < 1e-6f);

        rvc_free_index(&eng);
    }

    /* 3. Valid .npy v1 (<f4) and v2 (<f2 float16) round-trips */
    {
        const char *hdr = "{'descr': '<f4', 'fortran_order': False, 'shape': (2, 8), }";
        float vecs[16] = { 1,2,3,4,5,6,7,8, 8,7,6,5,4,3,2,1 };
        ByteBuf b; bb_init(&b);
        bb_append(&b, "\x93NUMPY", 6); bb_u8(&b, 1); bb_u8(&b, 0); bb_u16(&b, (uint16_t)strlen(hdr));
        bb_append(&b, hdr, strlen(hdr));
        bb_append(&b, vecs, sizeof(vecs));
        snprintf(path, sizeof(path), "%s/valid_f32.npy", dir);
        write_file_bytes(path, b.data, b.len);
        bb_free(&b);

        RvcEngine eng;
        memset(&eng, 0, sizeof(eng));
        eng.vec_dim = D;
        CHECK(rvc_load_npy_index(&eng, path, D) == 1);
        CHECK(eng.idx_rows == 2);
        CHECK(fabsf(eng.idx_raw[0] - 1.0f) < 1e-6f);
        CHECK(fabsf(eng.idx_raw[15] - 1.0f) < 1e-6f);
        rvc_free_index(&eng);
    }
    {
        const char *hdr = "{'descr': '<f2', 'fortran_order': False, 'shape': (1, 8), }";
        /* IEEE 754 binary16: 1.0=0x3C00, -2.0=0xC000, 0.5=0x3800, 0.0=0x0000, subnormal 0x0001 */
        uint16_t vecs16[8] = { 0x3C00, 0xC000, 0x3800, 0x0000, 0x0001, 0x7C00, 0x7E00, 0x3C00 };
        ByteBuf b; bb_init(&b);
        bb_append(&b, "\x93NUMPY", 6); bb_u8(&b, 2); bb_u8(&b, 0); bb_u32(&b, (uint32_t)strlen(hdr));
        bb_append(&b, hdr, strlen(hdr));
        bb_append(&b, vecs16, sizeof(vecs16));
        snprintf(path, sizeof(path), "%s/valid_f16.npy", dir);
        write_file_bytes(path, b.data, b.len);
        bb_free(&b);

        RvcEngine eng;
        memset(&eng, 0, sizeof(eng));
        eng.vec_dim = D;
        CHECK(rvc_load_npy_index(&eng, path, D) == 1);
        CHECK(eng.idx_rows == 1);
        CHECK(fabsf(eng.idx_raw[0] - 1.0f) < 1e-5f);
        CHECK(fabsf(eng.idx_raw[1] - (-2.0f)) < 1e-5f);
        CHECK(fabsf(eng.idx_raw[2] - 0.5f) < 1e-5f);
        CHECK(eng.idx_raw[4] > 0.0f && eng.idx_raw[4] < 1e-6f); /* subnormal decoded */
        /* +Inf (0x7C00) and NaN (0x7E00) sanitized to 0.0f */
        CHECK(eng.idx_raw[5] == 0.0f && eng.idx_raw[6] == 0.0f);
        for (int d = 0; d < D; d++) CHECK(isfinite(eng.idx_norm[d]));
        rvc_free_index(&eng);
    }
}

#ifdef __linux__
static volatile sig_atomic_t g_alrm_hits = 0;
static void wake_alrm_handler(int sig) {
    (void)sig;
    g_alrm_hits++;
}
#endif

static void test_n3k0_wake_fallback_timeout(void) {
    N3k0Wake w;
    n3k0_wake_reset(&w);
    CHECK(!n3k0_wake_is_open(&w));
#ifdef __linux__
    struct timespec t0, t1;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t0) == 0);
    n3k0_wake_wait_ms(&w, 35);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t1) == 0);
    double elapsed_ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0
                      + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
    /* Must honor caller timeout (~35ms), not spin at 1ms */
    CHECK(elapsed_ms >= 20.0 && elapsed_ms < 500.0);

    /* Signal-interrupted (EINTR) nanosleep fallback AND eventfd poll must both retry remaining time */
    {
        struct sigaction sa, old_sa;
        memset(&sa, 0, sizeof(sa));
        sa.sa_handler = wake_alrm_handler;
        /* Deliberately omit SA_RESTART so SIGALRM interrupts nanosleep/poll with EINTR */
        CHECK(sigaction(SIGALRM, &sa, &old_sa) == 0);

        struct itimerval it;
        memset(&it, 0, sizeof(it));
        it.it_value.tv_usec = 10000; /* 10 ms */
        g_alrm_hits = 0;
        CHECK(setitimer(ITIMER_REAL, &it, NULL) == 0);
        CHECK(clock_gettime(CLOCK_MONOTONIC, &t0) == 0);
        n3k0_wake_wait_ms(&w, 35);
        CHECK(clock_gettime(CLOCK_MONOTONIC, &t1) == 0);
        double fb_eintr_ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0
                           + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
        CHECK(g_alrm_hits >= 1);
        CHECK(fb_eintr_ms >= 22.0 && fb_eintr_ms < 500.0);

        /* Also verify eventfd poll() retries across EINTR */
        CHECK(n3k0_wake_init(&w) == 0);
        memset(&it, 0, sizeof(it));
        it.it_value.tv_usec = 10000; /* 10 ms */
        g_alrm_hits = 0;
        CHECK(setitimer(ITIMER_REAL, &it, NULL) == 0);
        CHECK(clock_gettime(CLOCK_MONOTONIC, &t0) == 0);
        n3k0_wake_wait_ms(&w, 35);
        CHECK(clock_gettime(CLOCK_MONOTONIC, &t1) == 0);
        double poll_eintr_ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0
                             + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
        CHECK(g_alrm_hits >= 1);
        CHECK(poll_eintr_ms >= 22.0 && poll_eintr_ms < 500.0);
        n3k0_wake_close(&w);

        memset(&it, 0, sizeof(it));
        setitimer(ITIMER_REAL, &it, NULL);
        sigaction(SIGALRM, &old_sa, NULL);
    }

    /* Zero and negative timeouts on uninitialized fallback must return promptly without hanging */
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t0) == 0);
    n3k0_wake_wait_ms(&w, 0);
    n3k0_wake_wait_ms(&w, -1);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t1) == 0);
    double short_ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0
                    + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
    CHECK(short_ms < 100.0);

    /* Initialized eventfd handle must wake immediately when signaled, AND -1 must not hang */
    CHECK(n3k0_wake_init(&w) == 0);
    CHECK(n3k0_wake_is_open(&w));
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t0) == 0);
    n3k0_wake_wait_ms(&w, -1);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t1) == 0);
    double neg_ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0
                  + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
    CHECK(neg_ms < 100.0);

    n3k0_wake_signal(&w);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t0) == 0);
    n3k0_wake_wait_ms(&w, 500);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t1) == 0);
    double sig_ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0
                  + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
    CHECK(sig_ms < 150.0);
    n3k0_wake_close(&w);
    CHECK(!n3k0_wake_is_open(&w));
#else
    n3k0_wake_wait_ms(&w, 5);
    n3k0_wake_wait_ms(&w, 0);
    n3k0_wake_wait_ms(&w, -1);
    if (n3k0_wake_init(&w) == 0) {
        n3k0_wake_wait_ms(&w, -1);
        n3k0_wake_signal(&w);
        n3k0_wake_wait_ms(&w, 200);
        n3k0_wake_close(&w);
    }
#endif

    /* Degenerate nb <= 1 leaves bands untouched; nb == 2 stays finite in n3k0_spec_update_band */
    float bands[N3K0_SPEC_BANDS];
    for (int i = 0; i < N3K0_SPEC_BANDS; i++) bands[i] = -77.0f;
    double pow2[2] = {0.0, 0.25};
    n3k0_spec_update_band(bands, pow2, 1, 48000.0);
    for (int i = 0; i < N3K0_SPEC_BANDS; i++) CHECK(bands[i] == -77.0f);
    n3k0_spec_update_band(bands, pow2, 2, 48000.0);
    for (int i = 0; i < N3K0_SPEC_BANDS; i++) CHECK(isfinite(bands[i]));
}

int main(int argc, char **argv) {
    CHECK(argc >= 2);
    const char *dir = argv[1];
    test_rt_ring_fifo_multi_wrap();
    test_rt_ring_uint32_wraparound();
    test_rt_ring_producer_overflow_cap();
    test_rt_ring_capture_overrun_and_silence_trim();
    test_rt_ring_playback_underrun_and_asrc();
    test_n3k0_wake_fallback_timeout();
    test_malformed_faiss_and_npy(dir);
    test_valid_faiss_and_voronoi_retrieval(dir);
    printf("c11_rt_and_faiss: ALL PASSED\n");
    return 0;
}
"#;

fn find_c_compiler() -> Option<String> {
    for cand in ["cc", "gcc", "clang"] {
        if Command::new(cand)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Some(cand.to_string());
        }
    }
    None
}

#[test]
fn c11_rt_ring_and_faiss_parser_harness() {
    let Some(cc) = find_c_compiler() else {
        if std::env::var("N3K0_REQUIRE_ENGINE").ok().as_deref() == Some("1") {
            panic!("N3K0_REQUIRE_ENGINE=1 set but no C compiler found on PATH for c11_rt_and_faiss");
        }
        eprintln!("skipping c11_rt_and_faiss: no C compiler found on PATH");
        return;
    };

    let tmp = TempDir::new("c11_rt_faiss");
    let src_path = tmp.path().join("harness.c");
    let bin_path: PathBuf = tmp
        .path()
        .join(if cfg!(windows) { "harness.exe" } else { "harness" });
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).expect("create temp data dir");
    fs::write(&src_path, C_HARNESS).expect("write C harness");

    let root = repo_root();
    let mut cmd = Command::new(&cc);
    cmd.args([
        "-std=gnu11",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-Wno-unused-function",
    ])
    .arg(format!("-I{}", root.join("src").display()))
    .arg("-isystem")
    .arg(root.join("third_party"))
    .arg(&src_path)
    .arg("-o")
    .arg(&bin_path);
    if cfg!(unix) {
        cmd.args(["-ldl", "-lm", "-lpthread"]);
    } else {
        cmd.args(["-lm", "-lpthread"]);
    }

    let build = cmd.output().expect("invoke C compiler");
    assert!(
        build.status.success(),
        "C11 harness compile failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let run = Command::new(&bin_path)
        .arg(&data_dir)
        .output()
        .expect("run C11 harness");
    assert!(
        run.status.success(),
        "C11 harness failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("ALL PASSED"),
        "unexpected harness stdout: {stdout}"
    );
}
