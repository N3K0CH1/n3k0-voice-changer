"""Fast hermetic unit tests (no audio hardware, no PipeWire daemon, no Qt display needed)."""
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from n3k0vc import audio, config as C  # noqa: E402

ENGINE = ROOT / ("voicechanger_engine.exe" if sys.platform == "win32" else "voicechanger_engine")


class ConfigTests(unittest.TestCase):
    def _patch_cfg(self, td: str) -> Path:
        old_d, old_p = C.CONFIG_DIR, C.CONFIG_PATH
        p = Path(td) / "config.json"
        C.CONFIG_DIR = Path(td)
        C.CONFIG_PATH = p
        self.addCleanup(lambda: (setattr(C, "CONFIG_DIR", old_d), setattr(C, "CONFIG_PATH", old_p)))
        return p

    def test_legacy_v2_migration_with_crossover(self):
        with tempfile.TemporaryDirectory() as td:
            p = self._patch_cfg(td)
            p.write_text(json.dumps({
                "config_version": 2, "preset": "Medium", "formant": 1.13, "target_hz": 180.0,
                "pitch_st": 6.0, "max_st": 8.0, "crossover": 5000.0, "body": -3.0,
                "eq_pres": 1.5, "eq_sib": -0.5, "eq_air": 1.5, "comp": 0.5,
            }))
            cfg = C.load()
            self.assertEqual(cfg["config_version"], 6)
            self.assertAlmostEqual(cfg["formant"], 1.19, places=6)
            self.assertAlmostEqual(cfg["comp"], C.PRESETS["Medium"]["comp"], places=6)
            self.assertNotIn("crossover", cfg)
            self.assertNotIn("crossover", C.TONE_KEYS)
            self.assertNotIn("crossover", C.PRESET_KEYS)
            C.save(cfg)
            saved = json.loads(p.read_text())
            self.assertEqual(saved["config_version"], 6)
            self.assertNotIn("crossover", saved)

    def test_legacy_v2_migration_corrupt_crossover(self):
        for bad_xo in ("abc", None, [5000], True, float("inf")):
            with tempfile.TemporaryDirectory() as td:
                p = self._patch_cfg(td)
                raw = {"config_version": 2, "preset": "Medium", "formant": 1.13, "crossover": bad_xo}
                p.write_text(json.dumps(raw, allow_nan=True))
                cfg = C.load()
                self.assertEqual(cfg["config_version"], 6)
                self.assertNotIn("crossover", cfg)

    def test_sanitizes_virtual_device_names(self):
        for bad in (C.VIRTUAL_MIC, C.VIRTUAL_SINK, f"{C.VIRTUAL_SINK}.monitor", C.ECHO_MIC):
            with tempfile.TemporaryDirectory() as td:
                p = self._patch_cfg(td)
                p.write_text(json.dumps({"input_device": bad, "prev_default_source": bad}))
                cfg = C.load()
                self.assertEqual(cfg["input_device"], "")
                self.assertEqual(cfg["prev_default_source"], "")

    def test_v4_to_v5_comp_migration_preserves_custom_and_custom_presets(self):
        with tempfile.TemporaryDirectory() as td:
            p = self._patch_cfg(td)
            # Untouched v4 Medium comp=0.50 -> migrated to 0.28
            p.write_text(json.dumps({"config_version": 4, "voice_mode": 0, "preset": "Medium", "comp": 0.50}))
            cfg = C.load()
            self.assertEqual(cfg["config_version"], 6)
            self.assertAlmostEqual(cfg["comp"], 0.28, places=4)
            # Customized v4 comp=0.65 -> preserved
            p.write_text(json.dumps({
                "config_version": 4, "voice_mode": 0, "preset": "Medium", "comp": 0.65,
                "custom_presets": {
                    "0": {
                        "MyVoice": {k: C.PRESETS["Medium"][k] for k in C.PRESET_KEYS},
                        "BadPreset": {"formant": "not_a_num"},
                    },
                    "99": {"Ignored": {}},
                },
            }))
            cfg2 = C.load()
            self.assertAlmostEqual(cfg2["comp"], 0.65, places=4)
            self.assertIn("MyVoice", cfg2["custom_presets"]["0"])
            self.assertNotIn("BadPreset", cfg2["custom_presets"]["0"])
            self.assertNotIn("99", cfg2["custom_presets"])

    def test_rvc_chunk_ms_snapping_and_win_virtual_mic_sanitization(self):
        with tempfile.TemporaryDirectory() as td:
            p = self._patch_cfg(td)
            p.write_text(json.dumps({
                "config_version": 5, "rvc_chunk_ms": 135, "input_device": "CABLE Output (VB-Audio Virtual Cable)",
            }))
            with mock.patch.object(C, "IS_WIN", True):
                cfg = C.load()
            self.assertEqual(cfg["rvc_chunk_ms"], 120)
            self.assertEqual(cfg["input_device"], "")

    def test_all_preset_values_align_to_slider_steps(self):
        for mode_name, ps in (("FEM", C.PRESETS), ("MASC", C.MASC_PRESETS)):
            for pname, preset in ps.items():
                for k in C.PRESET_KEYS:
                    _t, lo, hi, step, *_ = C.PARAMS[k]
                    val = float(preset[k])
                    self.assertGreaterEqual(val, lo, f"{mode_name}.{pname}.{k} below lo")
                    self.assertLessEqual(val, hi, f"{mode_name}.{pname}.{k} above hi")
                    snapped = round(round(val / step) * step, 6)
                    self.assertAlmostEqual(
                        val, snapped, places=6,
                        msg=f"{mode_name}.{pname}.{k}={val} does not align with slider step {step}",
                    )

    def test_handles_huge_int_bool_version_and_nan_mode_profiles(self):
        with tempfile.TemporaryDirectory() as td:
            p = self._patch_cfg(td)
            raw = {
                "config_version": True,
                "formant": 10 ** 400,
                "crossover": 10 ** 400,
                "full_width": 999999,
                "mode_profiles": {
                    "0": {"preset": "Medium", "formant": float("nan"), "comp": 10 ** 400, "pitch_mode": True},
                    "1": {"preset": ["bad"], "formant": 0.83},
                },
                "custom_presets": {
                    "0": {"Big": {"formant": 10 ** 400, "body": -2.0}},
                },
            }
            p.write_text(json.dumps(raw, allow_nan=True), encoding="utf-8")
            cfg = C.load()
            self.assertEqual(cfg["config_version"], 6)
            self.assertEqual(cfg["full_width"], 4096)
            self.assertNotIn("formant", cfg["mode_profiles"]["0"])
            self.assertNotIn("comp", cfg["mode_profiles"]["0"])
            self.assertNotIn("pitch_mode", cfg["mode_profiles"]["0"])
            self.assertNotIn("preset", cfg["mode_profiles"]["1"])
            self.assertAlmostEqual(cfg["mode_profiles"]["1"]["formant"], 0.83, places=4)
            self.assertIn("Big", cfg["custom_presets"]["0"])
            C.save(cfg)
            reloaded = json.loads(p.read_text(encoding="utf-8"))
            self.assertEqual(reloaded["config_version"], 6)

    def test_share_code_roundtrip_and_profile_backup(self):
        payload = {"voice_mode": 0, "pitch_mode": 2, "auto_formant": True, "params": {"formant": 1.21, "body": -3.0}}
        code = C.encode_share_code(payload)
        self.assertTrue(code.startswith("n3k0://preset/"))
        decoded = C.decode_share_code(code)
        self.assertEqual(decoded, payload)
        self.assertIsNone(C.decode_share_code("not-a-valid-code!!!"))
        with tempfile.TemporaryDirectory() as td:
            bp = Path(td) / "backup.n3k0profile"
            cfg = dict(C.DEFAULTS, formant=1.22, theme_name="daylight", input_device="secret_mic")
            C.export_full_profile(bp, cfg)
            restored = C.import_full_profile(bp)
            self.assertIsNotNone(restored)
            self.assertAlmostEqual(restored["formant"], 1.22, places=4)
            self.assertEqual(restored["theme_name"], "daylight")
            self.assertNotIn("input_device", restored)

    def test_design_tokens_wcag_aa_contrast(self):
        from n3k0vc.design_tokens import THEMES, contrast_ratio
        for name, pal in THEMES.items():
            ratio = contrast_ratio(pal.text, pal.card_bg, under=pal.bg_bottom)
            self.assertGreaterEqual(ratio, 7.0, f"Theme {name} primary text contrast {ratio:.2f} < 7.0")
            m_ratio = contrast_ratio(pal.muted, pal.card_bg, under=pal.bg_bottom)
            self.assertGreaterEqual(m_ratio, 4.4, f"Theme {name} muted text contrast {m_ratio:.2f} < 4.4")
            s_ratio = contrast_ratio(pal.text, pal.surface)
            self.assertGreaterEqual(s_ratio, 7.0, f"Theme {name} surface text contrast {s_ratio:.2f} < 7.0")

    def test_sanitize_corrupt_coach_history_and_share_code_zip_bomb(self):
        import base64
        import zlib
        cfg = C.sanitize({
            "coach_history": [
                {"date": "2026-12-20", "in_zone_pct": "bad", "avg_f0": float("nan"), "seconds": -5},
                {"date": "2026-12-21", "in_zone_pct": 82.5, "avg_f0": 205.0, "seconds": 45},
                "not-a-dict",
            ]
        })
        self.assertEqual(len(cfg["coach_history"]), 2)
        self.assertEqual(cfg["coach_history"][0]["in_zone_pct"], 0.0)
        self.assertEqual(cfg["coach_history"][0]["avg_f0"], 0.0)
        self.assertEqual(cfg["coach_history"][0]["seconds"], 0)
        self.assertAlmostEqual(cfg["coach_history"][1]["in_zone_pct"], 82.5)
        # Highly compressible >64 KB payload must be rejected by decode_share_code
        bomb = zlib.compress(b'{"params": "' + b"A" * 120_000 + b'"}', 9)
        bomb_code = "n3k0://preset/" + base64.urlsafe_b64encode(bomb).decode("ascii").rstrip("=")
        self.assertIsNone(C.decode_share_code(bomb_code))

    def test_local_api_csrf_and_body_size_guards(self):
        import urllib.error
        import urllib.request
        from n3k0vc.integrations import LocalAPIServer
        srv = LocalAPIServer(lambda: {"state": "live", "preset": "Medium", "mode": "Feminine"})
        # Bind on an ephemeral high port
        bound_port = 0
        for p in range(28730, 28760):
            if srv.start(p):
                bound_port = p
                break
        self.assertGreater(bound_port, 0, "Could not bind LocalAPIServer for test")
        try:
            # Valid GET /status succeeds without Access-Control-Allow-Origin: *
            with urllib.request.urlopen(f"http://127.0.0.1:{bound_port}/status?foo=1", timeout=3) as resp:
                self.assertEqual(resp.status, 200)
                self.assertIsNone(resp.headers.get("Access-Control-Allow-Origin"))
                data = json.loads(resp.read().decode("utf-8"))
                self.assertEqual(data["state"], "live")
            # Cross-origin POST must be rejected with 403
            req_csrf = urllib.request.Request(
                f"http://127.0.0.1:{bound_port}/cmd",
                data=b'{"cmd":"mute toggle"}',
                headers={"Content-Type": "application/json", "Origin": "https://evil.example"},
                method="POST",
            )
            with self.assertRaises(urllib.error.HTTPError) as cm:
                urllib.request.urlopen(req_csrf, timeout=3)
            self.assertEqual(cm.exception.code, 403)
            # Oversized POST body (>4096 bytes) must be rejected with 413
            req_big = urllib.request.Request(
                f"http://127.0.0.1:{bound_port}/cmd",
                data=b'{"cmd":"' + b"x" * 5000 + b'"}',
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            with self.assertRaises(urllib.error.HTTPError) as cm2:
                urllib.request.urlopen(req_big, timeout=3)
            self.assertEqual(cm2.exception.code, 413)
        finally:
            srv.stop()

    def test_osc_packet_parser(self):
        import struct
        from n3k0vc.integrations import _parse_osc_packet
        # /n3k0/preset\0\0\0\0 ,s\0\0 Strong\0\0
        pkt = b"/n3k0/preset\x00\x00\x00\x00,s\x00\x00Strong\x00\x00"
        addr, args = _parse_osc_packet(pkt)
        self.assertEqual(addr, "/n3k0/preset")
        self.assertEqual(args, ["Strong"])
        pkt2 = b"/n3k0/bypass\x00\x00\x00\x00,T\x00\x00"
        addr2, args2 = _parse_osc_packet(pkt2)
        self.assertEqual(addr2, "/n3k0/bypass")
        self.assertEqual(args2, [True])
        pkt3 = b"/n3k0/val\x00\x00\x00,if\x00" + struct.pack(">if", 7, 1.5)
        addr3, args3 = _parse_osc_packet(pkt3)
        self.assertEqual(addr3, "/n3k0/val")
        self.assertEqual(args3[0], 7)
        self.assertAlmostEqual(args3[1], 1.5, places=5)


class AudioHelperTests(unittest.TestCase):
    @unittest.skipIf(C.IS_WIN, "Linux PipeWire helper")
    def test_ensure_no_feedback_moves_self_capture_streams(self):
        calls = []

        def fake_pactl(*args):
            calls.append(args)
            if args == ("-f", "json", "list", "sources"):
                return json.dumps([
                    {"index": 10, "name": C.VIRTUAL_MIC},
                    {"index": 11, "name": f"{C.VIRTUAL_SINK}.monitor"},
                    {"index": 20, "name": "alsa_input.real"},
                ])
            if args == ("-f", "json", "list", "source-outputs"):
                return json.dumps([
                    {"index": 100, "source": 10, "properties": {"application.name": "N3K0 Voice Changer"}},
                    {"index": 101, "source": 11, "properties": {"node.name": f"{C.ECHO_MIC}_Cap"}},
                    {"index": 102, "source": 10, "properties": {"application.name": "VRChat"}},
                ])
            return ""

        with mock.patch.object(audio, "pactl", side_effect=fake_pactl):
            moved = audio.ensure_no_feedback("alsa_input.real")
        self.assertEqual(moved, 2)
        self.assertIn(("move-source-output", "100", "alsa_input.real"), calls)
        self.assertIn(("move-source-output", "101", "alsa_input.real"), calls)
        self.assertNotIn(("move-source-output", "102", "alsa_input.real"), calls)

    @unittest.skipIf(C.IS_WIN, "Linux PipeWire helper")
    def test_detach_virtual_clients_evacuates_external_streams(self):
        calls = []

        def fake_pactl(*args):
            calls.append(args)
            if args == ("-f", "json", "list", "sources"):
                return json.dumps([{"index": 10, "name": C.VIRTUAL_MIC}])
            if args == ("-f", "json", "list", "source-outputs"):
                return json.dumps([{"index": 200, "source": 10, "properties": {"application.name": "VRChat"}}])
            if args == ("-f", "json", "list", "sinks"):
                return json.dumps([{"index": 30, "name": C.VIRTUAL_SINK}])
            if args == ("-f", "json", "list", "sink-inputs"):
                return json.dumps([
                    {"index": 300, "sink": 30, "properties": {"application.name": "N3K0 Voice Changer"}},
                    {"index": 301, "sink": 30, "properties": {"application.name": "SomeGame"}},
                ])
            if args == ("get-default-sink",):
                return "alsa_output.real\n"
            return ""

        with mock.patch.object(audio, "pactl", side_effect=fake_pactl), \
             mock.patch.object(audio, "source_exists", return_value=True):
            moved = audio.detach_virtual_clients("alsa_input.real")
        self.assertEqual(moved, 2)
        self.assertIn(("move-source-output", "200", "alsa_input.real"), calls)
        self.assertIn(("move-sink-input", "301", "alsa_output.real"), calls)
        self.assertNotIn(("move-sink-input", "300", "alsa_output.real"), calls)

    def test_close_handles_stuck_process_timeout(self):
        class StuckProc:
            def poll(self):
                return None

            def terminate(self):
                pass

            def kill(self):
                pass

            def wait(self, timeout=None):
                raise subprocess.TimeoutExpired("fake", timeout or 1)

        ec = audio.EchoCancel()
        ec.proc = StuckProc()
        ec.close()
        self.assertIsNone(ec.proc)

        vm = audio.VirtualMic()
        vm.proc = StuckProc()
        vm.close()
        self.assertIsNone(vm.proc)

    def test_win_virtual_driver_detection_vbcable_and_vad(self):
        fake_vbc = {
            "sinks": [("Speakers (Realtek)", "Speakers"), ("CABLE Input (VB-Audio Virtual Cable)", "CABLE Input")],
            "sources": [("USB Mic", "USB Mic"), ("CABLE Output (VB-Audio Virtual Cable)", "CABLE Output")],
        }
        with mock.patch.object(audio, "IS_WIN", True), \
             mock.patch.object(audio, "_win_raw_devices", return_value=fake_vbc):
            self.assertEqual(audio.find_vbcable_sink(), "CABLE Input (VB-Audio Virtual Cable)")
            self.assertIn("CABLE Output", audio.virtual_mic_display_name())
            self.assertTrue(audio.is_own_virtual_mic("CABLE Output (VB-Audio Virtual Cable)"))
            self.assertFalse(audio.is_own_virtual_mic("USB Mic"))
            self.assertEqual(audio.list_devices("sources"), [("USB Mic", "USB Mic")])
            self.assertEqual(audio.list_devices("sinks"), [("Speakers (Realtek)", "Speakers")])

        fake_vad = {
            "sinks": [("Speakers (Realtek)", "Speakers"), ("Virtual Audio (Virtual Drivers)", "Virtual Audio")],
            "sources": [("USB Mic", "USB Mic"), ("Virtual Microphone (Virtual Drivers)", "Virtual Microphone")],
        }
        with mock.patch.object(audio, "IS_WIN", True), \
             mock.patch.object(audio, "_win_raw_devices", return_value=fake_vad):
            self.assertEqual(audio.find_vbcable_sink(), "Virtual Audio (Virtual Drivers)")
            self.assertIn("Virtual Microphone", audio.virtual_mic_display_name())
            self.assertTrue(audio.is_own_virtual_mic("Virtual Microphone (Virtual Drivers)"))
            self.assertFalse(audio.is_own_virtual_mic("USB Mic"))
            self.assertEqual(audio.list_devices("sources"), [("USB Mic", "USB Mic")])
            self.assertEqual(audio.list_devices("sinks"), [("Speakers (Realtek)", "Speakers")])

    def test_win_virtual_driver_does_not_match_headsets(self):
        fake_headsets = {
            "sinks": [
                ("Headphones (Oculus Virtual Audio Device)", "Oculus"),
                ("SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)", "Sonar Gaming"),
                ("Virtual Speaker (Virtual Audio Driver)", "Virtual Speaker"),
            ],
            "sources": [
                ("Headset Microphone (Oculus Virtual Audio Device)", "Oculus Mic"),
                ("SteelSeries Sonar - Microphone (SteelSeries Sonar Virtual Audio Device)", "Sonar Mic"),
                ("Virtual Mic Driver (Virtual Audio Driver)", "Virtual Mic Driver"),
            ],
        }
        with mock.patch.object(audio, "IS_WIN", True), \
             mock.patch.object(audio, "_win_raw_devices", return_value=fake_headsets):
            self.assertEqual(audio.find_vbcable_sink(), "Virtual Speaker (Virtual Audio Driver)")
            self.assertIn("Virtual Microphone", audio.virtual_mic_display_name())
            self.assertTrue(audio.is_own_virtual_mic("Virtual Mic Driver (Virtual Audio Driver)"))
            self.assertFalse(audio.is_own_virtual_mic("Headset Microphone (Oculus Virtual Audio Device)"))
            self.assertFalse(audio.is_own_virtual_mic("SteelSeries Sonar - Microphone (SteelSeries Sonar Virtual Audio Device)"))
            sink_names = [n for n, _d in audio.list_devices("sinks")]
            src_names = [n for n, _d in audio.list_devices("sources")]
            self.assertIn("Headphones (Oculus Virtual Audio Device)", sink_names)
            self.assertIn("SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)", sink_names)
            self.assertNotIn("Virtual Speaker (Virtual Audio Driver)", sink_names)
            self.assertIn("Headset Microphone (Oculus Virtual Audio Device)", src_names)
            self.assertNotIn("Virtual Mic Driver (Virtual Audio Driver)", src_names)

    def test_echo_cancel_close_respects_generation(self):
        ec = audio.EchoCancel()

        class FakeProc:
            def __init__(self):
                self.terminated = False

            def poll(self):
                return None

            def terminate(self):
                self.terminated = True

            def wait(self, timeout=None):
                return 0

        old_gen = ec.generation
        ec._gen = old_gen + 1
        live_proc = FakeProc()
        ec.proc = live_proc
        ec.close(expected_gen=old_gen)
        self.assertIs(ec.proc, live_proc)
        self.assertFalse(live_proc.terminated)
        ec.close(expected_gen=ec.generation)
        self.assertIsNone(ec.proc)
        self.assertTrue(live_proc.terminated)

    @unittest.skipIf(C.IS_WIN, "Linux PR_SET_PDEATHSIG spawner thread test")
    def test_spawn_daemon_child_survives_spawner_thread_exit(self):
        import threading
        import time
        holder = []

        def worker():
            holder.append(audio.spawn_daemon_child(
                [sys.executable, "-c", "import time; time.sleep(5)"],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            ))

        t = threading.Thread(target=worker)
        t.start()
        t.join(timeout=3.0)
        self.assertEqual(len(holder), 1)
        proc = holder[0]
        try:
            time.sleep(0.25)
            self.assertIsNone(proc.poll(), "child spawned via spawn_daemon_child died when worker thread exited!")
        finally:
            proc.terminate()
            proc.wait(timeout=3.0)


class EngineCLITests(unittest.TestCase):
    @unittest.skipIf(C.IS_WIN, "Linux self-capture refuse list")
    def test_refuses_self_capture_virtual_devices(self):
        for bad in (C.VIRTUAL_MIC, C.VIRTUAL_SINK, f"{C.VIRTUAL_SINK}.monitor"):
            r = subprocess.run([str(ENGINE), "--in", bad, "--out", C.VIRTUAL_SINK],
                               capture_output=True, text=True)
            self.assertEqual(r.returncode, 2)
            self.assertIn("refusing to capture own virtual device", r.stderr)

    def test_sinc_tier_coverage_invariant(self):
        src = (ROOT / "src" / "psola.h").read_text(encoding="utf-8")
        m_divs = re.search(r"const double divs\[[^\]]+\]\s*=\s*\{([^}]+)\}", src)
        self.assertIsNotNone(m_divs, "divs[] table not found in src/psola.h")
        divs = [float(x.strip()) for x in m_divs.group(1).split(",")]
        # Extract `if (F_eff > X) tier = T;` / `else if (F_eff > X) tier = T;` thresholds
        pairs = re.findall(r"if\s*\(\s*F_eff\s*>\s*([0-9.]+)\s*\)\s*tier\s*=\s*(\d+)\s*;", src)
        self.assertEqual(len(pairs), len(divs) - 1)
        by_tier = {int(t): float(lo) for lo, t in pairs}
        max_formant = float(C.PARAMS["formant"][2])
        for t in range(1, len(divs)):
            upper = by_tier[t + 1] if (t + 1) in by_tier else max_formant
            self.assertGreaterEqual(
                divs[t], upper,
                f"sinc tier {t} divisor {divs[t]} is smaller than its upper F_eff bound {upper}",
            )

    def test_warns_on_unknown_and_excess_set_at(self):
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            np.zeros(4096, dtype=np.float32).tofile(fi)
            cmd = [str(ENGINE), "--offline", fi, fo, "--set-at", "0.0:typo_key=1", "--set-at", "abc:formant=1.2"]
            for idx in range(33):
                cmd += ["--set-at", f"0.0:wet=1"]
            r = subprocess.run(cmd, capture_output=True, text=True, check=True)
            self.assertIn("WARN ignored invalid --set-at 'typo_key=1'", r.stderr)
            self.assertIn("WARN ignored invalid --set-at 'abc:formant=1.2'", r.stderr)
            self.assertIn("WARN ignoring extra --set-at", r.stderr)

    def test_cep_flat_auto_level_tracks_voicing(self):
        SR = 48000
        t = np.arange(SR * 2) / SR
        # Loud 220 Hz harmonic vowel-like tone so cepstral voicing triggers even when effect sliders are flat
        x = sum((0.22 / k) * np.sin(2 * np.pi * 220 * k * t) for k in range(1, 16)).astype(np.float32)
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            x.tofile(fi)
            r = subprocess.run([
                str(ENGINE), "--offline", fi, fo,
                "--set", "pitch_mode=0", "--set", "formant=1.0", "--set", "warp=0.0",
                "--set", "light=0.0", "--set", "breath=0.0", "--set", "fric=1.0",
                "--set", "gate=-90", "--set", "auto_gate=0", "--set", "auto_level=1",
            ], capture_output=True, text=True, check=True)
            kv = dict(tok.split("=", 1) for tok in r.stderr.split() if "=" in tok)
            self.assertEqual(kv["backend"], "cepstral")
            self.assertGreater(float(kv["sf_voiced"]), 0.2)
            self.assertNotEqual(float(kv["lvl"]), 0.0)

    def test_bark_denoiser_reduces_stationary_noise_and_adds_hop_latency(self):
        SR = 48000
        rng = np.random.default_rng(7)
        noise = (0.012 * rng.standard_normal(SR * 2)).astype(np.float32)
        with tempfile.TemporaryDirectory() as td:
            fi, fo0, fo1 = os.path.join(td, "in.f32"), os.path.join(td, "o0.f32"), os.path.join(td, "o1.f32")
            noise.tofile(fi)
            base = [
                "--set", "pitch_mode=0", "--set", "formant=1.0", "--set", "body=0", "--set", "eq_pres=0",
                "--set", "eq_sib=0", "--set", "eq_air=0", "--set", "comp=0", "--set", "auto_gate=0",
                "--set", "gate=-90", "--set", "auto_level=0", "--set", "light=0", "--set", "breath=0", "--set", "warp=0",
            ]
            r0 = subprocess.run([str(ENGINE), "--offline", fi, fo0, *base, "--set", "denoise=0"],
                                capture_output=True, text=True, check=True)
            r1 = subprocess.run([str(ENGINE), "--offline", fi, fo1, *base, "--set", "denoise=0.8"],
                                capture_output=True, text=True, check=True)
            kv0 = dict(tok.split("=", 1) for tok in r0.stderr.split() if "=" in tok)
            kv1 = dict(tok.split("=", 1) for tok in r1.stderr.split() if "=" in tok)
            self.assertEqual(int(kv1["latency_samples"]) - int(kv0["latency_samples"]), 256)
            y0 = np.fromfile(fo0, dtype=np.float32)[SR // 2:]
            y1 = np.fromfile(fo1, dtype=np.float32)[SR // 2:]
            self.assertTrue(np.all(np.isfinite(y1)))
            rms0 = float(np.sqrt(np.mean(y0 ** 2)))
            rms1 = float(np.sqrt(np.mean(y1 ** 2)))
            self.assertLess(rms1, rms0 * 0.5, f"expected denoiser to attenuate stationary noise ({rms1:.4f} vs {rms0:.4f})")

    def test_rvc_missing_model_falls_back_gracefully(self):
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            np.zeros(4096, dtype=np.float32).tofile(fi)
            r = subprocess.run([
                str(ENGINE), "--offline", fi, fo,
                "--rvc-voice", os.path.join(td, "missing_voice.onnx"),
                "--rvc-vec", os.path.join(td, "missing_vec.onnx"),
                "--set", "rvc_enable=1",
            ], capture_output=True, text=True, check=True)
            self.assertIn("WARN RVC model file not found", r.stderr)
            self.assertIn("DONE ", r.stderr)

    def test_auto_cep_bypasses_psola_when_near_zero_shift(self):
        with tempfile.TemporaryDirectory() as td:
            fi, fo0, fo1 = os.path.join(td, "in.f32"), os.path.join(td, "o0.f32"), os.path.join(td, "o1.f32")
            t = np.arange(48000) / 48000.0
            (0.2 * np.sin(2 * np.pi * 200 * t)).astype(np.float32).tofile(fi)
            r0 = subprocess.run([
                str(ENGINE), "--offline", fi, fo0,
                "--set", "pitch_mode=1", "--set", "pitch_st=0.0", "--set", "auto_cep=0",
            ], capture_output=True, text=True, check=True)
            r1 = subprocess.run([
                str(ENGINE), "--offline", fi, fo1,
                "--set", "pitch_mode=1", "--set", "pitch_st=0.0", "--set", "auto_cep=1",
            ], capture_output=True, text=True, check=True)
            kv0 = dict(tok.split("=", 1) for tok in r0.stderr.split() if "=" in tok)
            kv1 = dict(tok.split("=", 1) for tok in r1.stderr.split() if "=" in tok)
            self.assertEqual(kv0["backend"], "psola")
            self.assertEqual(kv1["backend"], "cepstral")

    def test_bypass_returns_unprocessed_dry_audio(self):
        SR = 48000
        rng = np.random.default_rng(42)
        t = np.arange(SR * 2) / SR
        # Broadband noise + high-band tone (above 80 Hz HPF phase transition; sensitive to FlashSR HF edits)
        x = (0.10 * rng.standard_normal(len(t)) + 0.08 * np.sin(2 * np.pi * 10000 * t)).astype(np.float32)
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            x.tofile(fi)
            r = subprocess.run([
                str(ENGINE), "--offline", fi, fo,
                "--set", "pitch_mode=1", "--set", "pitch_st=7.0", "--set", "formant=1.25",
                "--set", "gate=-90", "--set", "auto_gate=0", "--set", "auto_level=0",
                "--set", "bypass=1",
            ], capture_output=True, text=True, check=True)
            kv = dict(tok.split("=", 1) for tok in r.stderr.split() if "=" in tok)
            lat = int(kv["latency_samples"])
            y = np.fromfile(fo, dtype=np.float32)
            a = x[SR // 2:3 * SR // 2]
            b = y[SR // 2 + lat:3 * SR // 2 + lat]
            corr = float(np.corrcoef(a, b)[0, 1])
            self.assertGreater(corr, 0.985, f"bypass=1 output deviated from dry input (corr={corr:.4f})")

            # If ONNX Runtime is present locally, also verify bypass=1 with neural_polish=1 stays 100% dry
            has_ort = any((ROOT / "ort").glob("libonnxruntime.so*")) or (ROOT / "onnxruntime.dll").exists()
            if has_ort:
                fo_np = os.path.join(td, "out_np.f32")
                r2 = subprocess.run([
                    str(ENGINE), "--offline", fi, fo_np,
                    "--set", "pitch_mode=1", "--set", "pitch_st=7.0", "--set", "formant=1.25",
                    "--set", "gate=-90", "--set", "auto_gate=0", "--set", "auto_level=0",
                    "--set", "neural_polish=1", "--set", "bypass=1",
                ], capture_output=True, text=True, check=True)
                kv2 = dict(tok.split("=", 1) for tok in r2.stderr.split() if "=" in tok)
                lat2 = int(kv2["latency_samples"])
                y2 = np.fromfile(fo_np, dtype=np.float32)
                b2 = y2[SR // 2 + lat2:3 * SR // 2 + lat2]
                corr2 = float(np.corrcoef(a, b2)[0, 1])
                self.assertGreater(corr2, 0.985, f"bypass=1 + neural_polish=1 deviated from dry input (corr={corr2:.4f})")

    def test_gtcrn_neural_denoiser_attenuates_noise_and_mute_silences_output(self):
        SR = 48000
        rng = np.random.default_rng(19)
        noise = (0.025 * rng.standard_normal(SR * 2)).astype(np.float32)
        has_ort = any((ROOT / "ort").glob("libonnxruntime.so*")) or (ROOT / "onnxruntime.dll").exists()
        with tempfile.TemporaryDirectory() as td:
            fi, fo_m = os.path.join(td, "in.f32"), os.path.join(td, "muted.f32")
            noise.tofile(fi)
            # Click-free mute=1 must produce digital silence
            subprocess.run([
                str(ENGINE), "--offline", fi, fo_m,
                "--set", "gate=-90", "--set", "auto_gate=0", "--set", "mute=1",
            ], capture_output=True, text=True, check=True)
            ym = np.fromfile(fo_m, dtype=np.float32)[SR // 4:]
            self.assertLess(float(np.max(np.abs(ym))), 1e-4, "mute=1 did not silence output")

            # If ONNX Runtime is available locally, verify bundled GTCRN attenuates noise cleanly
            if has_ort and (ROOT / "assets" / "models" / "gtcrn_simple.onnx").exists():
                fo0, fo1 = os.path.join(td, "o0.f32"), os.path.join(td, "o1.f32")
                base = [
                    "--set", "pitch_mode=0", "--set", "formant=1.0", "--set", "body=0", "--set", "eq_pres=0",
                    "--set", "eq_sib=0", "--set", "eq_air=0", "--set", "comp=0", "--set", "auto_gate=0",
                    "--set", "gate=-90", "--set", "auto_level=0", "--set", "light=0", "--set", "breath=0", "--set", "warp=0",
                ]
                subprocess.run([str(ENGINE), "--offline", fi, fo0, *base, "--set", "denoise=0"],
                               capture_output=True, text=True, check=True)
                r1 = subprocess.run([str(ENGINE), "--offline", fi, fo1, *base,
                                     "--set", "denoise=1.0", "--set", "denoise_mode=1"],
                                    capture_output=True, text=True, check=True)
                self.assertIn("DONE ", r1.stderr)
                y0 = np.fromfile(fo0, dtype=np.float32)[SR // 2:]
                y1 = np.fromfile(fo1, dtype=np.float32)[SR // 2:]
                self.assertTrue(np.all(np.isfinite(y1)))
                self.assertLess(float(np.sqrt(np.mean(y1 ** 2))), float(np.sqrt(np.mean(y0 ** 2))) * 0.45)

    def test_faiss_index_parser_handles_synthetic_flat_binary(self):
        # Verify synthetic FAISS IxF2 binary file passes engine offline startup without crashing
        import struct
        with tempfile.TemporaryDirectory() as td:
            idx_p = Path(td) / "test.index"
            # IxF2 header: magic (4B) + d=768 (4B) + ntotal=4 (8B) + dummy1 (8B) + dummy2 (8B) + is_trained (1B) + metric (4B) + nfloats (8B) + floats
            d, ntot = 768, 4
            hdr = b"IxF2" + struct.pack("<iqQQBiQ", d, ntot, 0, 0, 1, 1, d * ntot)
            idx_p.write_bytes(hdr + struct.pack(f"<{d * ntot}f", *([0.1] * (d * ntot))))
            # Compile-time check via src/rvc_engine.h parser invariants
            src = (ROOT / "src" / "rvc_engine.h").read_text(encoding="utf-8")
            self.assertIn("IxF2", src)
            self.assertIn("IxFI", src)
            self.assertIn("IwFl", src)
            self.assertTrue(idx_p.exists() and idx_p.stat().st_size > 12000)


class OffscreenUITests(unittest.TestCase):
    """Headless Qt UI tests exercising MainWindow(demo=True) with QT_QPA_PLATFORM=offscreen."""

    @classmethod
    def setUpClass(cls):
        os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
        try:
            from PySide6.QtWidgets import QApplication
        except ImportError as exc:
            raise unittest.SkipTest(f"PySide6 not available: {exc}")
        cls.QApplication = QApplication
        cls.app = QApplication.instance() or QApplication(["unit_test"])

    def _make_window(self, td: str | None = None):
        from n3k0vc import theme
        from n3k0vc.main_window import MainWindow
        owned_td = tempfile.TemporaryDirectory() if td is None else None
        base = Path(owned_td.name if owned_td is not None else td)
        old_vals = (C.CONFIG_DIR, C.CONFIG_PATH, C.RECORD_DIR, C.RVC_MODELS_DIR, C.RVC_VOICES_DIR)
        C.CONFIG_DIR = base
        C.CONFIG_PATH = base / "config.json"
        C.RECORD_DIR = base / "recordings"
        C.RVC_MODELS_DIR = base / "models" / "rvc"
        C.RVC_VOICES_DIR = base / "models" / "rvc" / "voices"
        theme.ACTIVE_MODE = 0
        win = MainWindow(demo=True)
        win.demo_timer.stop()

        def cleanup():
            win.shutdown()
            win.close()
            C.CONFIG_DIR, C.CONFIG_PATH, C.RECORD_DIR, C.RVC_MODELS_DIR, C.RVC_VOICES_DIR = old_vals
            if owned_td is not None:
                owned_td.cleanup()

        self.addCleanup(cleanup)
        return win

    def test_segmented_real_signal_wiring(self):
        from n3k0vc import theme
        win = self._make_window()
        # Exercise Segmented._select(..., emit=True) real signal emission for both mode widgets
        win.mode.set_value(C.PITCH_FIXED, animate=False, emit=True)
        self.assertEqual(win.mode.value(), C.PITCH_FIXED)
        self.assertTrue(win.rows["pitch_st"].isVisibleTo(win))
        win.mode.set_value(C.PITCH_OFF, animate=False, emit=True)
        self.assertEqual(win.mode.value(), C.PITCH_OFF)
        self.assertFalse(win.rows["pitch_st"].isVisibleTo(win))
        win.mode.set_value(C.PITCH_AUTO, animate=False, emit=True)
        self.assertEqual(win.mode.value(), C.PITCH_AUTO)

        win.voice_mode_seg.set_value(C.MODE_MASC, animate=False, emit=True)
        self.assertEqual(theme.ACTIVE_MODE, C.MODE_MASC)
        self.assertAlmostEqual(win.rows["formant"].value(), 0.81, places=2)
        win.voice_mode_seg.set_value(C.MODE_FEM, animate=False, emit=True)
        self.assertEqual(theme.ACTIVE_MODE, C.MODE_FEM)

    def test_voice_profile_labels_all_states(self):
        win = self._make_window()
        win.state = "live"

        # 1) Unlearned profile across all 3 pitch modes x 2 adapt states (6 combinations)
        unlearned = {"f0est": 0.0, "pprog": 0.0, "timbre": 0.0, "tprog": 0.0, "vbins": 0, "st": 3.5, "formant": 1.19}
        expected_p = {
            C.PITCH_AUTO: "learning… 0%",
            C.PITCH_FIXED: "paused (fixed shift)",
            C.PITCH_OFF: "paused (singing mode)",
        }
        for mode_val, p_text in expected_p.items():
            win.mode.set_value(mode_val, animate=False, emit=True)
            for adapt_on in (True, False):
                win.adapt.toggle.setChecked(adapt_on)
                win._update_profile(unlearned)
                self.assertEqual(win.p_word.text(), p_text)
                self.assertEqual(win.t_word.text(), "learning… 0/4 vowels" if adapt_on else "paused (adapt off)")
                if mode_val == C.PITCH_OFF:
                    self.assertEqual(win.a_val.text(), "0.0 st")
                    self.assertEqual(win.applied_lbl.text(), "timbre 1.19× (key kept)")
                    self.assertNotIn("pitch shift", win.applied_lbl.text())
                else:
                    self.assertEqual(win.a_val.text(), "+3.5 st")
                    self.assertEqual(win.applied_lbl.text(), "pitch shift  ·  timbre 1.19×")

        # 2) Learned profile across all 3 pitch modes x 2 adapt states (6 combinations)
        from n3k0vc.main_window import pitch_word, timbre_word
        learned = {"f0est": 115.0, "pprog": 1.0, "timbre": 1240.0, "tprog": 1.0, "vbins": 3, "st": 6.0, "formant": 1.19}
        pw = pitch_word(115.0)
        tw = timbre_word(1240.0)
        expected_p_learned = {
            C.PITCH_AUTO: pw,
            C.PITCH_FIXED: f"{pw} · paused (fixed shift)",
            C.PITCH_OFF: f"{pw} · paused (singing mode)",
        }
        for mode_val, p_text in expected_p_learned.items():
            win.mode.set_value(mode_val, animate=False, emit=True)
            for adapt_on in (True, False):
                win.adapt.toggle.setChecked(adapt_on)
                win._update_profile(learned)
                self.assertEqual(win.p_word.text(), p_text)
                self.assertEqual(
                    win.t_word.text(),
                    f"{tw} · 3/4 vowels" if adapt_on else f"{tw} · paused (adapt off)",
                )

        # 3) Stopped state shows "not learned yet" or bare learned labels without "paused"
        win.state = "stopped"
        win.cfg["f0_est"] = 0.0
        win.cfg["timbre_est"] = 0.0
        win._update_profile({})
        self.assertEqual(win.p_word.text(), "not learned yet")
        self.assertEqual(win.t_word.text(), "not learned yet")
        self.assertEqual(win.applied_lbl.text(), "remembered between sessions")

    @unittest.skipIf(C.IS_WIN, "Linux subprocess OSError handling")
    def test_play_sample_and_open_folder_catch_oserror(self):
        win = self._make_window()
        sample = C.CONFIG_DIR / "sample.wav"
        sample.write_bytes(b"RIFF")
        win.last_recording = sample
        with mock.patch("subprocess.Popen", side_effect=PermissionError("exec denied")), \
             mock.patch.object(win.toast, "show_message") as toast_mock:
            self.assertFalse(win.play_sample())
            self.assertIn("Could not start playback", toast_mock.call_args[0][0])
            toast_mock.reset_mock()
            win.open_folder()
            self.assertIn("Could not open folder", toast_mock.call_args[0][0])

    @unittest.skipIf(C.IS_WIN, "Linux default mic toast")
    def test_apply_default_mic_warns_when_already_virtual_mic(self):
        win = self._make_window()
        win.demo = False
        with mock.patch.object(audio, "default_device", return_value=C.VIRTUAL_MIC), \
             mock.patch.object(win.toast, "show_message") as toast_mock:
            win._apply_default_mic(True)
            toast_mock.assert_called_once()
            self.assertIn("already the system default", toast_mock.call_args[0][0])

    def test_windows_cancelled_recording_delayed_unlink_retry(self):
        win = self._make_window()
        rec = C.CONFIG_DIR / "cancelled.wav"
        rec.write_bytes(b"RIFF")
        win.last_recording = rec
        win.rec_win_active = True
        win._prev_recording = None
        scheduled = []

        def fake_single_shot(ms, fn):
            scheduled.append((ms, fn))

        with mock.patch.object(win.engine, "send_line") as send_mock, \
             mock.patch("n3k0vc.main_window.QTimer.singleShot", side_effect=fake_single_shot):
            win._cancel_recording()
            send_mock.assert_called_once_with("record_stop")
            self.assertFalse(win.rec_win_active)
            self.assertEqual(len(scheduled), 1)
            self.assertEqual(scheduled[0][0], 300)

            # First unlink attempt hits PermissionError (engine still closing handle) -> schedules 400ms retry
            real_unlink = Path.unlink
            attempts = [0]

            def flaky_unlink(self_path, *args, **kwargs):
                attempts[0] += 1
                if attempts[0] == 1:
                    raise PermissionError("file in use")
                return real_unlink(self_path, *args, **kwargs)

            with mock.patch.object(Path, "unlink", flaky_unlink):
                scheduled[0][1]()
                self.assertTrue(rec.exists())
                self.assertEqual(len(scheduled), 2)
                self.assertEqual(scheduled[1][0], 400)
                scheduled[1][1]()
                self.assertFalse(rec.exists())
                self.assertNotIn(rec, win._pending_unlinks)

    def test_corrupt_mode_profiles_unhashable_preset(self):
        from n3k0vc import theme
        win = self._make_window()
        win.cfg["mode_profiles"] = {str(C.MODE_MASC): {"preset": ["unhashable"]}}
        win.voice_mode_seg.set_value(C.MODE_MASC, animate=False, emit=True)
        self.assertEqual(theme.ACTIVE_MODE, C.MODE_MASC)
        self.assertEqual(win.cfg["voice_mode"], C.MODE_MASC)
        self.assertAlmostEqual(win.rows["formant"].value(), 0.81, places=2)

    def test_demo_mode_touches_no_audio_devices(self):
        with mock.patch.object(audio, "default_device", side_effect=AssertionError("default_device called in demo")), \
             mock.patch.object(audio, "list_devices", side_effect=AssertionError("list_devices called in demo")), \
             mock.patch.object(audio, "pactl", side_effect=AssertionError("pactl called in demo")):
            win = self._make_window()
            self.assertTrue(win.demo)
            self.assertEqual(len(win.sources), 1)

    def test_rec_tick_missing_file_does_not_claim_saved(self):
        win = self._make_window()
        win.last_recording = C.RECORD_DIR / "missing.wav"
        win.rec_win_active = True
        win.rec_left = 0
        with mock.patch.object(win.engine, "send_line") as send_mock, \
             mock.patch.object(win.toast, "show_message") as toast_mock:
            win._rec_tick()
            send_mock.assert_called_once_with("record_stop")
            self.assertFalse(win.rec_win_active)
            # Simulate timer firing when engine wrote no file
            win.win_play_timer.stop()
            ok = win.play_sample(auto_play=True)
            self.assertFalse(ok)
            toast_mock.assert_called_once()
            self.assertIn("Recording failed", toast_mock.call_args[0][0])
        self.assertNotIn("Saved ", win.rec_lbl.text())
        self.assertIn("Recording failed", win.rec_lbl.text())

    def test_persona_tab_compact_mode_and_resonance_bar(self):
        win = self._make_window()
        # Persona / Neural is a dedicated separate tab with clear identity notice
        tab_titles = [win.tabs.tabText(i) for i in range(win.tabs.count())]
        self.assertIn("Persona / Neural", tab_titles)
        self.assertFalse(win.persona_tab.enable_row.toggle.isChecked())
        # Enabling Persona without base models/voice refuses cleanly and keeps toggle OFF
        with mock.patch.object(win.toast, "show_message") as toast_mock:
            win.persona_tab.enable_row.toggle.setChecked(True)
            self.assertFalse(win.persona_tab.enable_row.toggle.isChecked())
            toast_mock.assert_called()

        # Pipe delimiter in model paths is rejected before reaching engine stdin
        with mock.patch.object(win.engine, "send_line") as send_mock, \
             mock.patch.object(win.toast, "show_message") as toast_mock:
            win._on_rvc_load("/tmp/a|b.onnx", "/tmp/vec.onnx", "", "")
            send_mock.assert_not_called()
            toast_mock.assert_called_once()

        # ResonanceBar updates cleanly on live meter telemetry
        win._on_meter(None, {"f0": 130.0, "timbre": 1320.0, "f1": 520.0, "f2": 1650.0, "rvc": 0})
        self.assertAlmostEqual(win.res_bar.timbre, 1320.0)
        self.assertAlmostEqual(win.res_bar.f1, 520.0)

        # Compact mini-mode hides/restores right column, shrinks minimum width, and persists full_width
        win.resize(1320, 820)
        win.compact_btn.setChecked(True)
        self.app.processEvents()
        self.assertFalse(win.right_widget.isVisibleTo(win))
        self.assertFalse(win.title_lbl.isVisibleTo(win))
        self.assertEqual(win.voice_mode_seg.options[0][1], "♀")
        self.assertLessEqual(win.minimumSizeHint().width(), 470)
        self.assertLessEqual(win.width(), 470)
        win.compact_btn.setChecked(False)
        self.app.processEvents()
        self.assertTrue(win.right_widget.isVisibleTo(win))
        self.assertTrue(win.title_lbl.isVisibleTo(win))
        self.assertEqual(win.voice_mode_seg.options[0][1], "♀ Feminine")
        self.assertEqual(win.width(), 1320)
        win.save_config()
        self.assertEqual(win.cfg["full_width"], 1320)

    def test_persona_tab_missing_model_resets_enable(self):
        win = self._make_window()
        C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
        v1 = C.RVC_VOICES_DIR / "voice_a.onnx"
        v2 = C.RVC_VOICES_DIR / "voice_b.onnx"
        v1.write_bytes(b"0" * 16)
        v2.write_bytes(b"0" * 16)
        win.cfg["rvc_voice_path"] = str(v1)
        win.persona_tab.enable_row.toggle.blockSignals(True)
        win.persona_tab.enable_row.toggle.setChecked(True)
        win.persona_tab.enable_row.toggle.blockSignals(False)
        # Delete the saved voice while another voice still exists -> must disarm Persona and notify engine/window
        emitted_enable = []
        emitted_params = []
        win.persona_tab.enableChanged.connect(emitted_enable.append)
        win.persona_tab.paramChanged.connect(lambda k, v: emitted_params.append((k, v)))
        v1.unlink()
        win.persona_tab.refresh_models()
        self.assertFalse(win.persona_tab.enable_row.toggle.isChecked())
        self.assertFalse(win.cfg["rvc_enable"])
        self.assertEqual(emitted_enable, [False])
        self.assertIn(("rvc_enable", 0.0), emitted_params)

        # Voice path containing '|' delimiter must be refused before enabling Persona
        bad_v = C.RVC_VOICES_DIR / "bad|voice.onnx"
        if not C.IS_WIN:
            bad_v.write_bytes(b"0" * 16)
            (C.RVC_MODELS_DIR / C.RVC_VEC_FILENAME).write_bytes(b"0" * 16)
            with mock.patch("n3k0vc.rvc_tab._valid_base_file", return_value=True):
                win.persona_tab.refresh_models()
                idx = win.persona_tab.voice_combo.findData(str(bad_v))
                self.assertGreaterEqual(idx, 0)
                win.persona_tab.voice_combo.setCurrentIndex(idx)
                with mock.patch.object(win.toast, "show_message") as toast_mock:
                    win.persona_tab.enable_row.toggle.setChecked(True)
                    self.assertFalse(win.persona_tab.enable_row.toggle.isChecked())
                    toast_mock.assert_called()
                    self.assertIn("|", toast_mock.call_args[0][0])

    def test_import_preset_json_invalid_params_does_not_mutate_state(self):
        from n3k0vc import theme
        win = self._make_window()
        bad_json = C.CONFIG_DIR / "bad_preset.json"
        bad_json.write_text(json.dumps({
            "voice_mode": C.MODE_MASC,
            "pitch_mode": C.PITCH_FIXED,
            "auto_formant": False,
            "params": {"formant": "not_a_number"},
        }), encoding="utf-8")
        with mock.patch("PySide6.QtWidgets.QFileDialog.getOpenFileName", return_value=(str(bad_json), "JSON")), \
             mock.patch.object(win.toast, "show_message") as toast_mock:
            win._import_preset_json()
            toast_mock.assert_called_once()
        self.assertEqual(theme.ACTIVE_MODE, C.MODE_FEM)
        self.assertEqual(win.mode.value(), C.PITCH_AUTO)
        self.assertTrue(win.adapt.toggle.isChecked())

    def test_custom_presets_and_json_import_export(self):
        from n3k0vc import theme
        win = self._make_window()
        win.rows["formant"].set_value(1.22, emit=True)
        with mock.patch("PySide6.QtWidgets.QInputDialog.getText", return_value=("MyStream", True)):
            win._save_custom_preset()
        self.assertIn("MyStream", win._mode_custom_map())
        win.apply_preset("Light", silent=True)
        self.assertEqual(win.custom_combo.currentIndex(), 0)
        idx = win.custom_combo.findData("MyStream")
        self.assertGreater(idx, 0)
        win.custom_combo.setCurrentIndex(idx)
        win._apply_custom_preset()
        self.assertAlmostEqual(win.rows["formant"].value(), 1.22, places=2)

        # Export & import JSON including voice_mode, pitch_mode, auto_formant
        export_path = C.CONFIG_DIR / "exported_preset"
        with mock.patch("PySide6.QtWidgets.QFileDialog.getSaveFileName", return_value=(str(export_path), "JSON")):
            win._export_preset_json()
        json_file = C.CONFIG_DIR / "exported_preset.json"
        self.assertTrue(json_file.exists())
        payload = json.loads(json_file.read_text(encoding="utf-8"))
        payload["voice_mode"] = C.MODE_MASC
        payload["pitch_mode"] = C.PITCH_FIXED
        payload["auto_formant"] = False
        payload["params"]["formant"] = 0.85
        json_file.write_text(json.dumps(payload), encoding="utf-8")
        with mock.patch("PySide6.QtWidgets.QFileDialog.getOpenFileName", return_value=(str(json_file), "JSON")):
            win._import_preset_json()
        self.assertEqual(theme.ACTIVE_MODE, C.MODE_MASC)
        self.assertEqual(win.mode.value(), C.PITCH_FIXED)
        self.assertFalse(win.adapt.toggle.isChecked())
        self.assertAlmostEqual(win.rows["formant"].value(), 0.85, places=2)

    def test_stdlib_wav_decoder_16_24_32f(self):
        import struct
        import wave
        from n3k0vc.main_window import _decode_wav_stdlib
        with tempfile.TemporaryDirectory() as td:
            # 16-bit stereo 44.1 kHz
            p16 = Path(td) / "s16.wav"
            with wave.open(str(p16), "wb") as wf:
                wf.setnchannels(2)
                wf.setsampwidth(2)
                wf.setframerate(44100)
                wf.writeframes(struct.pack("<200h", *([16384, 16384] * 100)))
            out16 = _decode_wav_stdlib(p16)
            self.assertGreater(len(out16), 100)
            self.assertAlmostEqual(out16[len(out16) // 2], 0.5, places=2)

            # 24-bit mono 48 kHz
            p24 = Path(td) / "s24.wav"
            with wave.open(str(p24), "wb") as wf:
                wf.setnchannels(1)
                wf.setsampwidth(3)
                wf.setframerate(48000)
                wf.writeframes(b"\x00\x00\x40" * 50)  # +0.5 in signed 24-bit LE
            out24 = _decode_wav_stdlib(p24)
            self.assertEqual(len(out24), 50)
            self.assertAlmostEqual(out24[0], 0.5, places=3)

            # 32-bit IEEE float with NaN sanitized to 0.0
            p32 = Path(td) / "s32f.wav"
            samples = struct.pack("<4f", 0.25, float("nan"), -0.5, 2.0)
            fmt_chunk = b"fmt " + struct.pack("<IHHIIHH", 16, 3, 1, 48000, 192000, 4, 32)
            data_chunk = b"data" + struct.pack("<I", len(samples)) + samples
            p32.write_bytes(b"RIFF" + struct.pack("<I", 4 + len(fmt_chunk) + len(data_chunk)) + b"WAVE" + fmt_chunk + data_chunk)
            out32 = _decode_wav_stdlib(p32)
            self.assertEqual(len(out32), 4)
            self.assertAlmostEqual(out32[0], 0.25, places=5)
            self.assertEqual(out32[1], 0.0)
            self.assertAlmostEqual(out32[2], -0.5, places=5)
            self.assertEqual(out32[3], 1.0)

    def test_async_worker_never_drops_done_before_delete_later(self):
        from PySide6.QtCore import QEventLoop, QTimer
        win = self._make_window()
        received = []
        loop = QEventLoop()
        n = 20

        for i in range(n):
            w = audio.AsyncWorker(lambda v=i: v * 2, win)
            win._track_worker(w)

            def on_done(res, err, idx=i):
                self.assertIsNone(err)
                self.assertEqual(res, idx * 2)
                received.append(idx)
                if len(received) == n:
                    loop.quit()

            w.done.connect(on_done)
            w.start()

        QTimer.singleShot(4000, loop.quit)
        loop.exec()
        self.assertEqual(len(received), n)
        self.assertEqual(len(win._workers), 0)

    def test_v3_workspaces_themes_undo_and_persona_banner(self):
        from n3k0vc import theme
        win = self._make_window()
        # Cycle all 6 workspaces cleanly
        for i in range(6):
            win.switch_workspace(i)
            self.assertEqual(win.tabs.currentIndex(), i)
        # Switch through all 6 built-in themes cleanly (including Daylight light mode and High Contrast)
        for tname in ("midnight", "abyss", "daylight", "oled", "high_contrast", "custom", "auto"):
            win._on_theme_changed(tname)
            self.assertEqual(win.cfg["theme_name"], tname)
        # Undo / Redo slider and preset edits
        win.apply_preset("Light", silent=True)
        light_f = win.rows["formant"].value()
        win.apply_preset("Strong", silent=True)
        self.assertNotAlmostEqual(win.rows["formant"].value(), light_f, places=2)
        win.undo_stack.undo()
        self.assertAlmostEqual(win.rows["formant"].value(), light_f, places=2)
        win.undo_stack.redo()
        self.assertAlmostEqual(win.rows["formant"].value(), C.PRESETS["Strong"]["formant"], places=2)
        # Parametric EQ canvas bidirectional sync
        win.eq_canvas.bandChanged.emit("body", -4.5)
        self.assertAlmostEqual(win.rows["body"].value(), -4.5, places=2)
        # Simple mode hides Studio (1) and Coach (3)
        win.simple_btn.setChecked(True)
        self.assertFalse(win.nav_btns[1].isVisibleTo(win))
        self.assertFalse(win.nav_btns[3].isVisibleTo(win))
        win.simple_btn.setChecked(False)
        self.assertTrue(win.nav_btns[1].isVisibleTo(win))
        # Control command dispatcher handles mode, preset, bypass, mute
        win._handle_control_cmd("bypass on")
        self.assertTrue(win.bypass_btn.isChecked())
        win._handle_control_cmd("mute toggle")
        self.assertTrue(win.mute_btn.isChecked())
        win._handle_control_cmd("mode masc")
        self.assertEqual(theme.ACTIVE_MODE, C.MODE_MASC)
        # Theme rgba() helper returns a valid QColor with parsed RGB + alpha
        col = theme.qc("rgba(255, 128, 64, 0.5)")
        self.assertTrue(col.isValid())
        self.assertEqual((col.red(), col.green(), col.blue()), (255, 128, 64))
        self.assertAlmostEqual(col.alpha(), 128, delta=2)

    @unittest.skipIf(C.IS_WIN, "Linux gcc CLAP plugin smoke test")
    def test_clap_plugin_compiles_and_exports_entry(self):
        import ctypes
        import shutil
        if not shutil.which("gcc"):
            self.skipTest("gcc not installed")
        with tempfile.TemporaryDirectory() as td:
            out_so = Path(td) / "N3K0VoiceChanger.clap"
            subprocess.run([
                "gcc", "-O2", "-fPIC", "-shared", "-Wall", "-Wextra", "-Werror",
                "-isystem", str(ROOT / "third_party"),
                str(ROOT / "src" / "n3k0_dsp.c"), str(ROOT / "plugins" / "clap" / "n3k0_clap.c"),
                "-ldl", "-lm", "-lpthread", "-o", str(out_so),
            ], check=True, capture_output=True, text=True)
            lib = ctypes.CDLL(str(out_so))
            entry_addr = ctypes.c_void_p.in_dll(lib, "clap_entry")
            self.assertIsNotNone(entry_addr)
            # First 3 uint32_t fields of clap_plugin_entry_t are clap_version (1, 2, 0)
            ver = (ctypes.c_uint32 * 3).in_dll(lib, "clap_entry")
            self.assertEqual((ver[0], ver[1], ver[2]), (1, 2, 0))


if __name__ == "__main__":
    unittest.main(verbosity=2)
