"""Hermetic C11 DSP, CLAP 1.2 ABI, ONNX Runtime, Native Rust+Slint GUI, and Version Sync tests."""
from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
IS_WIN = sys.platform == "win32"
EXE = ".exe" if IS_WIN else ""
ENGINE = ROOT / f"voicechanger_engine{EXE}"


def _read_cargo_version() -> str:
    txt = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(r'^version\s*=\s*"([^"]+)"', txt, re.M)
    assert m, "version missing in Cargo.toml"
    return m.group(1)


def _find_native_bin(name: str) -> Path | None:
    fname = f"{name}{EXE}"
    for cand in (
        ROOT / "target" / "release" / fname,
        ROOT / "target" / "debug" / fname,
        ROOT / fname,
    ):
        if cand.is_file():
            return cand
    return None


def _find_ort_lib() -> Path | None:
    env_p = os.environ.get("N3K0_ORT_LIB", "").strip()
    if env_p and Path(env_p).is_file():
        return Path(env_p)
    cands = (
        [ROOT / "ort" / "onnxruntime.dll", ROOT / "onnxruntime.dll"]
        if IS_WIN
        else [
            ROOT / "ort" / "libonnxruntime.so.1",
            ROOT / "ort" / "libonnxruntime.so",
            Path("/usr/lib/libonnxruntime.so.1"),
            Path("/usr/lib64/libonnxruntime.so.1"),
        ]
    )
    for c in cands:
        if c.is_file():
            return c
    return None


class IntegrationTests(unittest.TestCase):
    def _require_or_skip_ort(self) -> Path | None:
        p = _find_ort_lib()
        if p is None and os.environ.get("N3K0_REQUIRE_ORT") == "1":
            self.fail("N3K0_REQUIRE_ORT=1 but no local ONNX Runtime shared library was found")
        return p

    def test_version_sync_across_all_manifests(self):
        ver = _read_cargo_version()
        checks = [
            (ROOT / "rust" / "src" / "config.rs", f'pub const VERSION: &str = "{ver}";'),
            (ROOT / "CMakeLists.txt", f"VERSION {ver}"),
            (ROOT / "plugins" / "clap" / "n3k0_clap.c", f'"{ver}"'),
            (ROOT / "installer" / "n3k0vc.iss", f'AppVersion "{ver}"'),
            (ROOT / "packaging" / "aur" / "PKGBUILD", f"pkgver={ver}"),
            (ROOT / "packaging" / "scoop" / "n3k0-voice-changer.json", f'"version": "{ver}"'),
            (ROOT / "packaging" / "winget" / "N3K0CH1.N3K0VoiceChanger.yaml", f"PackageVersion: {ver}"),
            (ROOT / "README.md", f"v{ver}"),
            (ROOT / "CHANGELOG.md", f"## {ver}"),
        ]
        in_git = (ROOT / ".git").exists()
        for fp, needle in checks:
            if not fp.exists() and not in_git and fp.relative_to(ROOT).parts[0] in ("installer", "packaging"):
                continue
            txt = fp.read_text(encoding="utf-8")
            self.assertIn(needle, txt, f"{fp.name} missing expected version marker {needle!r}")

    @unittest.skipIf(IS_WIN, "Linux gcc CLAP plugin smoke test")
    def test_clap_plugin_compiles_and_exports_entry(self):
        if not shutil.which("gcc"):
            self.skipTest("gcc not installed")
        ver = _read_cargo_version()
        with tempfile.TemporaryDirectory() as td:
            out_so = Path(td) / "N3K0VoiceChanger.clap"
            subprocess.run([
                "gcc", "-O2", "-fPIC", "-shared", "-Wall", "-Wextra", "-Werror",
                "-isystem", str(ROOT / "third_party"),
                str(ROOT / "src" / "n3k0_dsp.c"), str(ROOT / "plugins" / "clap" / "n3k0_clap.c"),
                "-ldl", "-lm", "-lpthread", "-o", str(out_so),
            ], check=True, capture_output=True, text=True)
            # Real CLAP 1.2 ABI host harness: params, flags, latency restart, timed events, zero-fill, NaN guard, odd frames, clap.state
            host_c = Path(td) / "clap_host_test.c"
            host_bin = Path(td) / "clap_host_test"
            host_c.write_text(f"""
#include <assert.h>
#include <dlfcn.h>
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef uint32_t clap_id;
typedef struct {{ uint32_t major, minor, revision; }} clap_version_t;
typedef struct clap_plugin_descriptor {{
    clap_version_t clap_version;
    const char *id, *name, *vendor, *url, *manual_url, *support_url, *version, *description;
    const char *const *features;
}} clap_plugin_descriptor_t;
typedef struct clap_host {{
    clap_version_t clap_version;
    void *host_data;
    const char *name, *vendor, *url, *version;
    const void *(*get_extension)(const struct clap_host *, const char *);
    void (*request_restart)(const struct clap_host *);
    void (*request_process)(const struct clap_host *);
    void (*request_callback)(const struct clap_host *);
}} clap_host_t;
typedef struct {{ uint32_t size, time; uint16_t space_id, type; uint32_t flags; }} clap_event_header_t;
typedef struct {{
    clap_event_header_t header; clap_id param_id; void *cookie;
    int32_t note_id; int16_t port_index, channel, key; double value;
}} clap_event_param_value_t;
typedef struct clap_input_events {{
    void *ctx;
    uint32_t (*size)(const struct clap_input_events *);
    const clap_event_header_t *(*get)(const struct clap_input_events *, uint32_t);
}} clap_input_events_t;
typedef struct {{ float **data32; double **data64; uint32_t channel_count, latency; uint64_t constant_mask; }} clap_audio_buffer_t;
typedef struct {{
    int64_t steady_time; uint32_t frames_count; const void *transport;
    const clap_audio_buffer_t *audio_inputs; clap_audio_buffer_t *audio_outputs;
    uint32_t audio_inputs_count, audio_outputs_count;
    const clap_input_events_t *in_events; const void *out_events;
}} clap_process_t;
typedef struct clap_plugin {{
    const clap_plugin_descriptor_t *desc; void *plugin_data;
    bool (*init)(const struct clap_plugin *);
    void (*destroy)(const struct clap_plugin *);
    bool (*activate)(const struct clap_plugin *, double, uint32_t, uint32_t);
    void (*deactivate)(const struct clap_plugin *);
    bool (*start_processing)(const struct clap_plugin *);
    void (*stop_processing)(const struct clap_plugin *);
    void (*reset)(const struct clap_plugin *);
    int32_t (*process)(const struct clap_plugin *, const clap_process_t *);
    const void *(*get_extension)(const struct clap_plugin *, const char *);
    void (*on_main_thread)(const struct clap_plugin *);
}} clap_plugin_t;
typedef struct {{ uint32_t (*get)(const clap_plugin_t *); }} clap_plugin_latency_t;
typedef struct {{ void (*changed)(const clap_host_t *); }} clap_host_latency_t;
typedef struct {{
    clap_id id; uint32_t flags; void *cookie; char name[256]; char module[1024];
    double min_value, max_value, default_value;
}} clap_param_info_t;
typedef struct {{
    uint32_t (*count)(const clap_plugin_t *);
    bool (*get_info)(const clap_plugin_t *, uint32_t, clap_param_info_t *);
    bool (*get_value)(const clap_plugin_t *, clap_id, double *);
    bool (*value_to_text)(const clap_plugin_t *, clap_id, double, char *, uint32_t);
    bool (*text_to_value)(const clap_plugin_t *, clap_id, const char *, double *);
    void (*flush)(const clap_plugin_t *, const clap_input_events_t *, const void *);
}} clap_plugin_params_t;
typedef struct clap_plugin_factory {{
    uint32_t (*get_plugin_count)(const struct clap_plugin_factory *);
    const clap_plugin_descriptor_t *(*get_plugin_descriptor)(const struct clap_plugin_factory *, uint32_t);
    const clap_plugin_t *(*create_plugin)(const struct clap_plugin_factory *, const clap_host_t *, const char *);
}} clap_plugin_factory_t;
typedef struct {{
    clap_version_t clap_version;
    bool (*init)(const char *); void (*deinit)(void); const void *(*get_factory)(const char *);
}} clap_plugin_entry_t;
typedef struct clap_istream {{ void *ctx; int64_t (*read)(const struct clap_istream *, void *, uint64_t); }} clap_istream_t;
typedef struct clap_ostream {{ void *ctx; int64_t (*write)(const struct clap_ostream *, const void *, uint64_t); }} clap_ostream_t;
typedef struct {{
    bool (*save)(const clap_plugin_t *, const clap_ostream_t *);
    bool (*load)(const clap_plugin_t *, const clap_istream_t *);
}} clap_plugin_state_t;
typedef struct {{
    void (*rescan)(const clap_host_t *, uint32_t);
    void (*clear)(const clap_host_t *, clap_id, uint32_t);
    void (*request_flush)(const clap_host_t *);
}} clap_host_params_t;

static int g_cb_req = 0, g_lat_changed = 0, g_restart_req = 0, g_rescan_req = 0;
static void h_lat_changed(const clap_host_t *h) {{ (void)h; g_lat_changed++; }}
static void h_par_rescan(const clap_host_t *h, uint32_t f) {{ (void)h; if (f & 1u) g_rescan_req++; }}
static void h_par_clear(const clap_host_t *h, clap_id id, uint32_t f) {{ (void)h; (void)id; (void)f; }}
static const clap_host_latency_t kHLat = {{ h_lat_changed }};
static const clap_host_params_t kHPar = {{ h_par_rescan, h_par_clear, NULL }};
static const void *h_ext(const clap_host_t *h, const char *id) {{
    (void)h;
    if (strcmp(id, "clap.latency") == 0) return (const void *)&kHLat;
    if (strcmp(id, "clap.params") == 0) return (const void *)&kHPar;
    return NULL;
}}
static void h_noop(const clap_host_t *h) {{ (void)h; }}
static void h_restart(const clap_host_t *h) {{ (void)h; g_restart_req++; }}
static void h_cb(const clap_host_t *h) {{ (void)h; g_cb_req++; }}

typedef struct {{ uint8_t buf[512]; size_t len, pos; }} MemStream;
static int64_t ms_write(const clap_ostream_t *s, const void *buf, uint64_t sz) {{
    MemStream *m = (MemStream *)s->ctx;
    if (m->len + sz > sizeof(m->buf)) return -1;
    memcpy(m->buf + m->len, buf, (size_t)sz);
    m->len += (size_t)sz;
    return (int64_t)sz;
}}
static int64_t ms_read(const clap_istream_t *s, void *buf, uint64_t sz) {{
    MemStream *m = (MemStream *)s->ctx;
    size_t rem = m->len - m->pos;
    if (rem == 0) return 0;
    size_t n = (size_t)sz < rem ? (size_t)sz : rem;
    memcpy(buf, m->buf + m->pos, n);
    m->pos += n;
    return (int64_t)n;
}}

typedef struct {{ clap_event_param_value_t items[4]; uint32_t count; }} EvList;
static uint32_t ev_size(const clap_input_events_t *l) {{ return ((const EvList *)l->ctx)->count; }}
static const clap_event_header_t *ev_get(const clap_input_events_t *l, uint32_t i) {{
    return &((const EvList *)l->ctx)->items[i].header;
}}

int main(void) {{
    void *dl = dlopen("{out_so.as_posix()}", RTLD_NOW);
    assert(dl != NULL);
    const clap_plugin_entry_t *e = (const clap_plugin_entry_t *)dlsym(dl, "clap_entry");
    assert(e && e->clap_version.major == 1 && e->clap_version.minor == 2);
    assert(e->init("{out_so.as_posix()}"));
    const clap_plugin_factory_t *f = (const clap_plugin_factory_t *)e->get_factory("clap.plugin-factory");
    assert(f && f->get_plugin_count(f) == 1);
    const clap_plugin_descriptor_t *d = f->get_plugin_descriptor(f, 0);
    assert(d && strcmp(d->version, "{ver}") == 0);

    clap_host_t host = {{{{1,2,0}}, NULL, "test", "n3k0", "", "1.0", h_ext, h_restart, h_noop, h_cb}};
    const clap_plugin_t *p = f->create_plugin(f, &host, d->id);
    assert(p && p->init(p));
    assert(!p->activate(p, 44100.0, 64, 1024));
    assert(p->activate(p, 48000.0, 64, 1024));

    const clap_plugin_params_t *par = (const clap_plugin_params_t *)p->get_extension(p, "clap.params");
    const clap_plugin_latency_t *lat = (const clap_plugin_latency_t *)p->get_extension(p, "clap.latency");
    const clap_plugin_state_t *st_ext = (const clap_plugin_state_t *)p->get_extension(p, "clap.state");
    assert(par && lat && st_ext);
    uint32_t lat0 = lat->get(p);
    assert(lat0 > 256u);
    uint32_t npar = par->count(p);
    assert(npar == 8u);
    for (uint32_t i = 0; i < npar; i++) {{
        clap_param_info_t info;
        assert(par->get_info(p, i, &info));
        assert((info.flags & (1u << 5)) != 0);
        assert((info.flags & (1u << 2)) == 0);
        if (i == 7) assert((info.flags & (1u << 4)) != 0);
    }}

    EvList fl = {{{{0}}, 1}};
    fl.items[0].header = (clap_event_header_t){{sizeof(clap_event_param_value_t), 0, 0, 5, 0}};
    fl.items[0].param_id = 6;
    fl.items[0].value = 0.75;
    clap_input_events_t fl_ev = {{&fl, ev_size, ev_get}};
    par->flush(p, &fl_ev, NULL);
    double pv = 0.0;
    assert(par->get_value(p, 6, &pv) && fabs(pv - 0.75) < 1e-6);

    float inL[512], inR[512], outL[512], outR[512];
    float *inP[2] = {{inL, inR}}, *outP[2] = {{outL, outR}};
    clap_audio_buffer_t ib = {{inP, NULL, 2, 0, 0}}, ob = {{outP, NULL, 2, 0, 0}};
    assert(p->start_processing(p));

    for (int i = 0; i < 128; i++) outL[i] = outR[i] = 99.0f;
    clap_process_t pr_noin = {{0, 128, NULL, NULL, &ob, 0, 1, NULL, NULL}};
    assert(p->process(p, &pr_noin) == 1);
    for (int i = 0; i < 128; i++) assert(outL[i] == 0.0f && outR[i] == 0.0f);

    float *nullInP[2] = {{NULL, inR}};
    clap_audio_buffer_t ib_null = {{nullInP, NULL, 2, 0, 0}};
    for (int i = 0; i < 128; i++) outL[i] = outR[i] = -77.0f;
    clap_process_t pr_nullin = {{0, 128, NULL, &ib_null, &ob, 1, 1, NULL, NULL}};
    assert(p->process(p, &pr_nullin) == 1);
    for (int i = 0; i < 128; i++) assert(outL[i] == 0.0f && outR[i] == 0.0f);

    for (int i = 0; i < 512; i++) {{
        float s = 0.2f * sinf(2.0f * 3.14159265f * 200.0f * (float)i / 48000.0f);
        inL[i] = inR[i] = s;
    }}
    EvList timed = {{{{0}}, 2}};
    timed.items[0].header = (clap_event_header_t){{sizeof(clap_event_param_value_t), 0, 0, 5, 0}};
    timed.items[0].param_id = 6;
    timed.items[0].value = 1.0;
    timed.items[1].header = (clap_event_header_t){{sizeof(clap_event_param_value_t), 256, 0, 5, 0}};
    timed.items[1].param_id = 1;
    timed.items[1].value = 0.0;
    clap_input_events_t tev = {{&timed, ev_size, ev_get}};
    clap_process_t pr_t = {{0, 512, NULL, &ib, &ob, 1, 1, &tev, NULL}};
    assert(p->process(p, &pr_t) == 1);
    for (int blk = 0; blk < 3; blk++) {{
        clap_process_t pr2 = {{0, 512, NULL, &ib, &ob, 1, 1, NULL, NULL}};
        assert(p->process(p, &pr2) == 1);
        for (int i = 0; i < 512; i++) assert(isfinite(outL[i]) && isfinite(outR[i]));
    }}
    assert(g_cb_req > 0);
    p->on_main_thread(p);
    assert(g_restart_req > 0);
    p->stop_processing(p);
    p->deactivate(p);
    assert(p->activate(p, 48000.0, 64, 1024));
    assert(g_lat_changed > 0);
    assert(lat->get(p) != lat0);
    assert(p->start_processing(p));

    const uint32_t odd_n[4] = {{137u, 333u, 1u, 0u}};
    for (int k = 0; k < 4; k++) {{
        uint32_t nf = odd_n[k];
        for (uint32_t i = 0; i < nf; i++) {{
            inL[i] = NAN;
            inR[i] = 0.25f * sinf(2.0f * 3.14159265f * 220.0f * (float)i / 48000.0f);
        }}
        clap_process_t pr_o = {{0, nf, NULL, &ib, &ob, 1, 1, NULL, NULL}};
        assert(p->process(p, &pr_o) == 1);
        for (uint32_t i = 0; i < nf; i++) assert(isfinite(outL[i]) && isfinite(outR[i]));
    }}

    p->reset(p);
    assert(par->get_value(p, 1, &pv) && fabs(pv - 0.0) < 1e-6);
    MemStream ms = {{{{0}}, 0, 0}};
    clap_ostream_t os_s = {{&ms, ms_write}};
    assert(st_ext->save(p, &os_s));
    assert(ms.len > 16);

    const clap_plugin_t *p2 = f->create_plugin(f, &host, d->id);
    assert(p2 && p2->init(p2) && p2->activate(p2, 48000.0, 64, 1024));
    clap_istream_t is_s = {{&ms, ms_read}};
    assert(st_ext->load(p2, &is_s));
    assert(g_rescan_req > 0);
    double pv2 = -1.0;
    assert(par->get_value(p2, 1, &pv2) && fabs(pv2 - 0.0) < 1e-6);
    assert(par->get_value(p2, 6, &pv2) && fabs(pv2 - 1.0) < 1e-6);
    assert(p2->start_processing(p2));
    clap_process_t pr_p2 = {{0, 256, NULL, &ib, &ob, 1, 1, NULL, NULL}};
    assert(p2->process(p2, &pr_p2) == 1);
    p2->stop_processing(p2);
    p2->deactivate(p2);
    p2->destroy(p2);

    p->stop_processing(p);
    p->deactivate(p);
    p->destroy(p);
    e->deinit();
    dlclose(dl);
    return 0;
}}
""", encoding="utf-8")
            subprocess.run(["gcc", "-O2", str(host_c), "-ldl", "-lm", "-o", str(host_bin)],
                           check=True, capture_output=True, text=True)
            subprocess.run([str(host_bin)], check=True, capture_output=True, text=True)

    def test_midstream_mode_switches_and_cli_guards(self):
        if not ENGINE.is_file():
            self.skipTest("standalone voicechanger_engine binary not built")
        SR = 48000
        t = np.arange(SR * 2, dtype=np.float32) / SR
        sig = (0.20 * np.sin(2.0 * np.pi * 175.0 * t) + 0.08 * np.sin(2.0 * np.pi * 525.0 * t)).astype(np.float32)
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            sig.tofile(fi)
            r = subprocess.run([
                str(ENGINE), "--offline", fi, fo,
                "--set", "auto_gate=0", "--set", "gate=-90", "--set", "auto_level=0", "--set", "comp=0",
                "--set", "denoise_mode=0", "--set", "denoise=0.0",
                "--set-at", "0.5:denoise=0.85", "--set-at", "1.0:voice_mode=1", "--set-at", "1.4:denoise=0.0",
            ], capture_output=True, text=True, check=True)
            self.assertIn("DONE ", r.stderr)
            y = np.fromfile(fo, dtype=np.float32)
            self.assertTrue(np.all(np.isfinite(y)))
            seg = y[int(0.4 * SR):int(1.8 * SR)]
            best = cur = 0
            for v in (np.abs(seg) < 1e-6):
                cur = cur + 1 if v else 0
                if cur > best:
                    best = cur
            self.assertLess(best, 32, f"Bark/voice_mode mid-stream switch injected {best} zero samples")

            if self._require_or_skip_ort() is not None:
                fo2 = os.path.join(td, "out_np.f32")
                r2 = subprocess.run([
                    str(ENGINE), "--offline", fi, fo2,
                    "--set", "pitch_mode=0", "--set", "auto_gate=0", "--set", "gate=-90", "--set", "auto_level=0",
                    "--set", "neural_polish=0", "--set-at", "0.6:neural_polish=1", "--set-at", "1.3:neural_polish=0",
                ], capture_output=True, text=True, check=True)
                self.assertIn("Neural Polish ready", r2.stderr)
                y2 = np.fromfile(fo2, dtype=np.float32)
                self.assertGreaterEqual(len(y2), SR * 2)
                self.assertTrue(np.all(np.isfinite(y2)))
                seg2 = y2[int(0.4 * SR):int(1.8 * SR)]
                self.assertGreater(float(np.sqrt(np.mean(seg2 ** 2))), 0.02)
                best2 = cur2 = 0
                for v in (np.abs(seg2) < 1e-6):
                    cur2 = cur2 + 1 if v else 0
                    if cur2 > best2:
                        best2 = cur2
                self.assertLess(best2, 32, f"FlashSR mid-stream switch injected {best2} zero samples")

        if not IS_WIN:
            rg = subprocess.run([
                str(ENGINE), "--in", "N3K0_VoiceChanger_Mic", "--out", "N3K0_VoiceChanger_Sink",
                "--mon", "N3K0_VoiceChanger_Sink", "--set-at", "0.5:formant=1.2",
            ], capture_output=True, text=True, timeout=5)
            self.assertNotEqual(rg.returncode, 0)
            self.assertIn("WARN --set-at is only supported in --offline mode", rg.stderr)
            self.assertIn("WARN ignoring --mon", rg.stderr)

    def test_gtcrn_toggle_and_async_load_zero_gap(self):
        ort_lib = self._require_or_skip_ort()
        if ort_lib is None or not ENGINE.is_file():
            self.skipTest("local ONNX Runtime or standalone engine unavailable")
        self.assertTrue((ROOT / "assets" / "models" / "gtcrn_simple.onnx").is_file())
        SR = 48000
        t = np.arange(SR * 2, dtype=np.float32) / SR
        rng = np.random.default_rng(7)
        sig = (0.18 * np.sin(2.0 * np.pi * 180.0 * t) + 0.08 * np.sin(2.0 * np.pi * 540.0 * t)
               + 0.015 * rng.standard_normal(SR * 2)).astype(np.float32)
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            sig.tofile(fi)
            r = subprocess.run([
                str(ENGINE), "--offline", fi, fo,
                "--set", "pitch_mode=0", "--set", "formant=1.0", "--set", "body=0", "--set", "eq_pres=0",
                "--set", "eq_sib=0", "--set", "eq_air=0", "--set", "comp=0", "--set", "auto_gate=0",
                "--set", "gate=-90", "--set", "auto_level=0", "--set", "light=0", "--set", "breath=0", "--set", "warp=0",
                "--set", "denoise_mode=1", "--set", "denoise=0.0",
                "--set-at", "0.8:denoise=1.0", "--set-at", "1.4:denoise=0.0",
            ], capture_output=True, text=True, check=True)
            self.assertIn("Neural Denoiser ready", r.stderr)
            y = np.fromfile(fo, dtype=np.float32)
            self.assertTrue(np.all(np.isfinite(y)))
            seg = y[int(0.6 * SR):int(1.8 * SR)]
            best = cur = 0
            for v in (np.abs(seg) < 1e-6):
                cur = cur + 1 if v else 0
                if cur > best:
                    best = cur
            self.assertLess(best, 32, f"GTCRN mid-stream toggle injected {best} consecutive zero samples")

            if not IS_WIN and shutil.which("gcc"):
                c_src = Path(td) / "gtcrn_async_test.c"
                c_bin = Path(td) / "gtcrn_async_test"
                c_src.write_text(f"""
#include <assert.h>
#include <math.h>
#include <stdio.h>
#define N3K0_ENGINE_AS_LIB 1
#include "{(ROOT / "voicechanger_engine.c").as_posix()}"

int main(void) {{
    Engine *e = (Engine *)calloc(1, sizeof(Engine));
    assert(e != NULL);
    assert(engine_init(e, 0, 0.0, 0.0, NAN, NAN) == 0);
    e->gtcrn_tried = 1;
    int rl = 0;
    const char *ks[] = {{"pitch_mode", "formant", "auto_gate", "gate", "auto_level", "comp",
                         "body", "eq_pres", "eq_sib", "eq_air", "light", "breath", "warp",
                         "denoise", "denoise_mode"}};
    const double vs[] = {{0.0, 1.0, 0.0, -90.0, 0.0, 0.0,
                          0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                          1.0, 1.0}};
    for (int i = 0; i < 15; i++) assert(apply_param_locked(&e->inst_audio, &rl, ks[i], vs[i]));
    e->inst_audio_dirty = 1;

    float in[BLOCK_SIZE], out[BLOCK_SIZE];
    int max_z = 0, cur_z = 0;
    for (int blk = 0; blk < 90; blk++) {{
        if (blk == 40) {{
            assert(gtcrn_init(&e->gtcrn) == 0);
            assert(__atomic_load_n(&e->gtcrn.available, __ATOMIC_ACQUIRE) == 1);
        }}
        for (int i = 0; i < BLOCK_SIZE; i++) {{
            double ph = 2.0 * 3.141592653589793 * 200.0 * (double)(blk * BLOCK_SIZE + i) / 48000.0;
            in[i] = (float)(0.22 * sin(ph) + 0.08 * sin(3.0 * ph));
        }}
        engine_process(e, in, out);
        if (blk >= 25) {{
            for (int i = 0; i < BLOCK_SIZE; i++) {{
                assert(isfinite(out[i]));
                if (fabsf(out[i]) < 1e-6f) {{
                    if (++cur_z > max_z) max_z = cur_z;
                }} else {{
                    cur_z = 0;
                }}
            }}
        }}
    }}
    assert(e->gtcrn.active == 1);
    assert(max_z < 32);
    engine_free(e);
    free(e);
    return 0;
}}
""", encoding="utf-8")
                subprocess.run([
                    "gcc", "-O2", "-I", str(ROOT), "-isystem", str(ROOT / "third_party"),
                    str(c_src), "-ldl", "-lm", "-lpthread", "-o", str(c_bin),
                ], check=True, capture_output=True, text=True)
                subprocess.run(
                    [str(c_bin)],
                    cwd=str(ROOT),
                    env=dict(os.environ, N3K0_ORT_LIB=str(ort_lib)),
                    check=True, capture_output=True, text=True,
                )

    def test_rvc_synthetic_onnx_runtime_load_infer(self):
        ort_lib = self._require_or_skip_ort()
        if ort_lib is None or not ENGINE.is_file():
            self.skipTest("local ONNX Runtime or standalone engine unavailable")

        def _varint(v: int) -> bytes:
            out = bytearray()
            while True:
                b = v & 0x7F
                v >>= 7
                if v:
                    out.append(b | 0x80)
                else:
                    out.append(b)
                    return bytes(out)

        def _f_var(fn: int, v: int) -> bytes:
            return _varint((fn << 3) | 0) + _varint(v & ((1 << 64) - 1))

        def _f_bytes(fn: int, b: bytes) -> bytes:
            return _varint((fn << 3) | 2) + _varint(len(b)) + b

        def _vi(name: str, elem_type: int, dims: list[int | str]) -> bytes:
            sh = b"".join(_f_bytes(1, _f_var(1, d) if isinstance(d, int) else _f_bytes(2, d.encode())) for d in dims)
            tt = _f_var(1, elem_type) + _f_bytes(2, sh)
            return _f_bytes(1, name.encode()) + _f_bytes(2, _f_bytes(1, tt))

        def _t_i64(name: str, vals: list[int]) -> bytes:
            return (_f_var(1, len(vals)) + _f_var(2, 7)
                    + b"".join(_f_var(7, v) for v in vals) + _f_bytes(8, name.encode()))

        def _attr_ints(name: str, vals: list[int]) -> bytes:
            return _f_bytes(1, name.encode()) + b"".join(_f_var(8, v) for v in vals) + _f_var(20, 7)

        def _node(ins: list[str], outs: list[str], op: str, attrs: tuple[bytes, ...] = ()) -> bytes:
            return (b"".join(_f_bytes(1, x.encode()) for x in ins)
                    + b"".join(_f_bytes(2, x.encode()) for x in outs)
                    + _f_bytes(4, op.encode())
                    + b"".join(_f_bytes(5, a) for a in attrs))

        def _model(graph: bytes) -> bytes:
            opset = _f_bytes(1, b"") + _f_var(2, 13)
            return _f_var(1, 7) + _f_bytes(7, graph) + _f_bytes(8, opset)

        vec_graph = (
            _f_bytes(1, _node(["source"], ["pooled"], "AveragePool",
                              (_attr_ints("kernel_shape", [320]), _attr_ints("strides", [320]))))
            + _f_bytes(1, _node(["pooled"], ["feats"], "Transpose", (_attr_ints("perm", [0, 2, 1]),)))
            + _f_bytes(2, b"synth_vec")
            + _f_bytes(11, _vi("source", 1, [1, 1, "N"]))
            + _f_bytes(12, _vi("feats", 1, [1, "T", 1]))
        )
        voice_graph = (
            _f_bytes(1, _node(["phone", "reps"], ["tiled"], "Tile"))
            + _f_bytes(1, _node(["tiled", "out_sh"], ["audio"], "Reshape"))
            + _f_bytes(2, b"synth_rvc")
            + _f_bytes(5, _t_i64("reps", [1, 1, 480]))
            + _f_bytes(5, _t_i64("out_sh", [1, 1, -1]))
            + _f_bytes(11, _vi("phone", 1, [1, "T", 1]))
            + _f_bytes(11, _vi("phone_lengths", 7, [1]))
            + _f_bytes(11, _vi("pitch", 7, [1, "T"]))
            + _f_bytes(11, _vi("pitchf", 1, [1, "T"]))
            + _f_bytes(11, _vi("ds", 7, [1]))
            + _f_bytes(12, _vi("audio", 1, [1, 1, "S"]))
        )

        with tempfile.TemporaryDirectory() as td:
            vec_p = Path(td) / "synth_vec.onnx"
            voice_p = Path(td) / "synth_voice.onnx"
            vec_p.write_bytes(_model(vec_graph))
            voice_p.write_bytes(_model(voice_graph))
            fi, fo = Path(td) / "in.f32", Path(td) / "out.f32"
            SR = 48000
            t = np.arange(SR, dtype=np.float32) / SR
            (0.25 * np.sin(2.0 * np.pi * 190.0 * t)).astype(np.float32).tofile(fi)
            r = subprocess.run([
                str(ENGINE), "--offline", str(fi), str(fo),
                "--rvc-voice", str(voice_p), "--rvc-vec", str(vec_p),
                "--set", "rvc_enable=1", "--set", "rvc_chunk_ms=160",
                "--set", "auto_gate=0", "--set", "gate=-90",
            ], cwd=str(ROOT), capture_output=True, text=True, check=True)
            self.assertIn("INFO RVC Persona ready", r.stderr)
            self.assertIn("sr=48000 Hz", r.stderr)
            self.assertIn("DONE ", r.stderr)
            y = np.fromfile(fo, dtype=np.float32)
            self.assertGreaterEqual(len(y), SR)
            self.assertTrue(np.all(np.isfinite(y)))
            self.assertGreater(float(np.max(np.abs(y))), 1e-4)

    def test_native_rust_slint_headless_screenshots_and_ctl(self):
        app_bin = _find_native_bin("n3k0-voice-changer")
        ctl_bin = _find_native_bin("n3k0vc-ctl")
        if app_bin is None or ctl_bin is None:
            self.skipTest("native Rust binaries not built yet")

        with tempfile.TemporaryDirectory() as td:
            shots = [
                ("stage.png", ["--demo", "--workspace", "0", "--theme", "midnight"]),
                ("studio.png", ["--demo", "--workspace", "1", "--theme", "daylight"]),
                ("compact.png", ["--demo", "--compact", "--theme", "high_contrast"]),
                ("wizard.png", ["--demo", "--modal", "wizard"]),
            ]
            for fname, extra in shots:
                out_png = Path(td) / fname
                r = subprocess.run(
                    [str(app_bin), *extra, "--screenshot", str(out_png)],
                    cwd=str(ROOT), capture_output=True, text=True, timeout=30,
                )
                self.assertEqual(r.returncode, 0, f"{fname} failed: {r.stderr}")
                self.assertTrue(out_png.is_file() and out_png.stat().st_size > 10_000,
                                f"{fname} missing or suspiciously small")

            r_help = subprocess.run([str(ctl_bin), "--help"], capture_output=True, text=True, timeout=10)
            self.assertEqual(r_help.returncode, 0)
            self.assertIn("n3k0vc-ctl status", r_help.stdout)

            env = dict(os.environ, N3K0_IPC_NAME=f"n3k0-nonexistent-{os.getpid()}")
            r_st = subprocess.run([str(ctl_bin), "status"], env=env, capture_output=True, text=True, timeout=10)
            self.assertEqual(r_st.returncode, 1)
            self.assertIn("not running", (r_st.stdout + r_st.stderr).lower())


if __name__ == "__main__":
    unittest.main(verbosity=2)
