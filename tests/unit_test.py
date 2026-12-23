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
        from n3k0vc.design_tokens import THEMES, contrast_ratio, resolve_palette
        for name, pal in THEMES.items():
            ratio = contrast_ratio(pal.text, pal.card_bg, under=pal.bg_bottom)
            self.assertGreaterEqual(ratio, 7.0, f"Theme {name} primary text contrast {ratio:.2f} < 7.0")
            m_ratio = contrast_ratio(pal.muted, pal.card_bg, under=pal.bg_bottom)
            self.assertGreaterEqual(m_ratio, 4.4, f"Theme {name} muted text contrast {m_ratio:.2f} < 4.4")
            s_ratio = contrast_ratio(pal.text, pal.surface)
            self.assertGreaterEqual(s_ratio, 7.0, f"Theme {name} surface text contrast {s_ratio:.2f} < 7.0")
            # Active accent buttons/pills must maintain WCAG AA (AAA for High Contrast) on both gradient stops
            min_on = 6.5 if name.startswith("high_contrast") else 4.5
            a1 = contrast_ratio(pal.on_accent, pal.accent)
            a2 = contrast_ratio(pal.on_accent, pal.accent2)
            self.assertGreaterEqual(a1, min_on, f"Theme {name} on_accent/accent contrast {a1:.2f} < {min_on}")
            self.assertGreaterEqual(a2, min_on, f"Theme {name} on_accent/accent2 contrast {a2:.2f} < {min_on}")
        # Custom light accent must switch on_accent to dark ink automatically
        bright_custom = resolve_palette("custom", 0, custom_fem="#fde047")
        self.assertEqual(bright_custom.on_accent, "#000000")
        self.assertGreaterEqual(contrast_ratio(bright_custom.on_accent, bright_custom.accent), 10.0)

    def test_sanitize_corrupt_coach_history_and_share_code_zip_bomb(self):
        import base64
        import zlib
        cfg = C.sanitize({
            "coach_history": [
                {"date": "2026-12-20", "in_zone_pct": "bad", "avg_f0": float("nan"), "seconds": -5},
                {"date": "2026-12-21", "in_zone_pct": 82.5, "avg_f0": 205.0, "seconds": 45},
                "not-a-dict",
            ],
            "app_profiles": {
                "Discord": "Strong",
                "VRChat": float("nan"),
                "": "Medium",
                "OBS": ["not", "str"],
            },
        })
        self.assertEqual(len(cfg["coach_history"]), 2)
        self.assertEqual(cfg["coach_history"][0]["in_zone_pct"], 0.0)
        self.assertEqual(cfg["coach_history"][0]["avg_f0"], 0.0)
        self.assertEqual(cfg["coach_history"][0]["seconds"], 0)
        self.assertAlmostEqual(cfg["coach_history"][1]["in_zone_pct"], 82.5)
        self.assertEqual(cfg["app_profiles"], {"Discord": "Strong"})
        # Config with sanitized app_profiles must serialize cleanly with allow_nan=False
        json.dumps(cfg, allow_nan=False)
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

    def test_v31_wcag_theme_contrast_matrix_and_config_immutability(self):
        from n3k0vc import design_tokens as DT

        # 1) Full WCAG AA / AAA contrast matrix across ALL built-in themes x BOTH voice modes
        for tname in ("midnight", "abyss", "daylight", "oled", "high_contrast"):
            for vm in (C.MODE_FEM, C.MODE_MASC):
                p = DT.resolve_palette(tname, vm)
                min_ratio = 7.0 if tname == "high_contrast" else 4.5
                for bg_name in ("bg_top", "surface", "popup"):
                    bg = getattr(p, bg_name)
                    if bg.startswith("#"):
                        self.assertGreaterEqual(
                            DT.contrast_ratio(p.text, bg), min_ratio,
                            f"{tname}/m{vm}: text {p.text} on {bg_name} {bg}",
                        )
                for acc_name in ("accent", "accent2", "accent_hover", "accent2_hover"):
                    acc = getattr(p, acc_name)
                    self.assertGreaterEqual(
                        DT.contrast_ratio(p.on_accent, acc), min_ratio,
                        f"{tname}/m{vm}: on_accent {p.on_accent} on {acc_name} {acc}",
                    )
                self.assertGreaterEqual(
                    DT.contrast_ratio(p.red, p.popup), min_ratio,
                    f"{tname}/m{vm}: red {p.red} on popup {p.popup}",
                )
                self.assertGreaterEqual(
                    DT.contrast_ratio(p.amber, p.well), 4.5,
                    f"{tname}/m{vm}: amber {p.amber} on well {p.well}",
                )
                self.assertGreaterEqual(
                    DT.contrast_ratio(p.target_line, p.well), 4.5,
                    f"{tname}/m{vm}: target_line {p.target_line} on well {p.well}",
                )
        # Midnight & Abyss distinguish Feminine vs Masculine palettes
        self.assertNotEqual(DT.resolve_palette("midnight", 0).accent, DT.resolve_palette("midnight", 1).accent)
        self.assertNotEqual(DT.resolve_palette("abyss", 0).accent, DT.resolve_palette("abyss", 1).accent)
        # Extreme custom accents stay WCAG AA compliant (including accent_hi / accent2_hi on surface_hi & popup)
        for hx in ("#ffffff", "#000000", "#ffff00", "#777777", "#ff00ff", "#2563eb", "#0000ff", "#111111"):
            for vm in (C.MODE_FEM, C.MODE_MASC):
                cp = DT.build_custom_palette(vm, hx, hx)
                self.assertGreaterEqual(DT.contrast_ratio(cp.on_accent, cp.accent), 4.5)
                self.assertGreaterEqual(DT.contrast_ratio(cp.on_accent, cp.accent_hover), 4.5)
                self.assertGreaterEqual(DT.contrast_ratio(cp.accent_hi, cp.surface_hi), 4.5)
                self.assertGreaterEqual(DT.contrast_ratio(cp.accent2_hi, cp.surface_hi), 4.5)
                self.assertGreaterEqual(DT.contrast_ratio(cp.accent_hi, cp.popup), 4.5)
                self.assertGreaterEqual(DT.contrast_ratio(cp.accent2_hi, cp.popup), 4.5)
        # Daylight #LiveBadge green contrast >= 4.5:1
        day = DT.resolve_palette("daylight", 0)
        self.assertGreaterEqual(DT.contrast_ratio(day.green, "#def6e7"), 4.5)

        # 2) sanitize() & export_full_profile() never mutate caller dict and strip machine-local paths
        raw_cfg = {
            "formant": 1.19,
            "mode_profiles": {"0": {"formant": 1.2}},
            "rvc_voice_path": "/home/user/v.onnx",
            "rvc_index_path": "/home/user/v.index",
        }
        snap = json.dumps(raw_cfg, sort_keys=True)
        out = C.sanitize(raw_cfg)
        self.assertEqual(json.dumps(raw_cfg, sort_keys=True), snap)
        out["mode_profiles"]["0"]["formant"] = 99.0
        self.assertEqual(raw_cfg["mode_profiles"]["0"]["formant"], 1.2)
        with tempfile.TemporaryDirectory() as td:
            bp = Path(td) / "test.n3k0profile"
            C.export_full_profile(bp, raw_cfg)
            self.assertEqual(json.dumps(raw_cfg, sort_keys=True), snap)
            imp = C.import_full_profile(bp)
            self.assertIsNotNone(imp)
            self.assertNotIn("rvc_voice_path", imp)
            self.assertNotIn("rvc_index_path", imp)

    def test_v31_osc_bundle_recursive_parser(self):
        import struct
        from n3k0vc.integrations import _parse_osc_packets

        m1 = b"/n3k0/bypass\x00\x00\x00\x00,T\x00\x00"
        m2 = b"/n3k0/preset\x00\x00\x00\x00,s\x00\x00Strong\x00\x00"
        m3 = b"/n3k0/mute\x00\x00,s\x00\x000\x00\x00\x00"
        inner_bundle = b"#bundle\x00" + b"\x00" * 8 + struct.pack(">I", len(m2)) + m2 + struct.pack(">I", len(m3)) + m3
        outer_bundle = (
            b"#bundle\x00" + b"\x00" * 8
            + struct.pack(">I", len(m1)) + m1
            + struct.pack(">I", len(inner_bundle)) + inner_bundle
        )
        pkts = _parse_osc_packets(outer_bundle)
        self.assertEqual(pkts, [("/n3k0/bypass", [True]), ("/n3k0/preset", ["Strong"]), ("/n3k0/mute", ["0"])])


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

    @staticmethod
    def _find_ort_lib() -> Path | None:
        env_p = os.environ.get("N3K0_ORT_LIB", "").strip()
        if env_p and Path(env_p).is_file():
            return Path(env_p)
        for cand in (
            ROOT / "ort" / "libonnxruntime.so.1",
            ROOT / "ort" / "libonnxruntime.so",
            ROOT / "libonnxruntime.so.1",
            ROOT / "onnxruntime.dll",
            ROOT / "ort" / "onnxruntime.dll",
        ):
            if cand.is_file():
                return cand
        for p in sorted((ROOT / "ort").glob("libonnxruntime.so*")):
            if p.is_file():
                return p
        return None

    def _require_or_skip_ort(self) -> Path | None:
        lib = self._find_ort_lib()
        if lib is not None:
            return lib
        if os.environ.get("N3K0_REQUIRE_ORT") == "1":
            self.fail("N3K0_REQUIRE_ORT=1 is set, but ONNX Runtime library was not found in ort/ or N3K0_ORT_LIB")
        return None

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

            # If ONNX Runtime is present locally (or required in CI), verify bypass=1 with neural_polish=1 stays 100% dry
            if self._require_or_skip_ort() is not None:
                fo_np = os.path.join(td, "out_np.f32")
                r2 = subprocess.run([
                    str(ENGINE), "--offline", fi, fo_np,
                    "--set", "pitch_mode=1", "--set", "pitch_st=7.0", "--set", "formant=1.25",
                    "--set", "gate=-90", "--set", "auto_gate=0", "--set", "auto_level=0",
                    "--set", "neural_polish=1", "--set", "bypass=1",
                ], capture_output=True, text=True, check=True)
                self.assertIn("Neural Polish ready", r2.stderr)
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
        ort_lib = self._require_or_skip_ort()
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

            # If ONNX Runtime is available locally (or required in CI), verify bundled GTCRN attenuates noise cleanly
            if ort_lib is not None:
                self.assertTrue((ROOT / "assets" / "models" / "gtcrn_simple.onnx").is_file())
                fo0, fo1 = os.path.join(td, "o0.f32"), os.path.join(td, "o1.f32")
                base = [
                    "--set", "pitch_mode=0", "--set", "formant=1.0", "--set", "body=0", "--set", "eq_pres=0",
                    "--set", "eq_sib=0", "--set", "eq_air=0", "--set", "comp=0", "--set", "auto_gate=0",
                    "--set", "gate=-90", "--set", "auto_level=0", "--set", "light=0", "--set", "breath=0", "--set", "warp=0",
                ]
                r0 = subprocess.run([str(ENGINE), "--offline", fi, fo0, *base, "--set", "denoise=0"],
                                    capture_output=True, text=True, check=True)
                r1 = subprocess.run([str(ENGINE), "--offline", fi, fo1, *base,
                                     "--set", "denoise=1.0", "--set", "denoise_mode=1"],
                                    capture_output=True, text=True, check=True)
                self.assertIn("Neural Denoiser ready", r1.stderr)
                self.assertIn("DONE ", r1.stderr)
                kv0 = dict(tok.split("=", 1) for tok in r0.stderr.split() if "=" in tok)
                kv1 = dict(tok.split("=", 1) for tok in r1.stderr.split() if "=" in tok)
                self.assertEqual(int(kv1["latency_samples"]) - int(kv0["latency_samples"]), 1304)
                y0 = np.fromfile(fo0, dtype=np.float32)[SR // 2:]
                y1 = np.fromfile(fo1, dtype=np.float32)[SR // 2:]
                self.assertTrue(np.all(np.isfinite(y1)))
                self.assertLess(float(np.sqrt(np.mean(y1 ** 2))), float(np.sqrt(np.mean(y0 ** 2))) * 0.45)

    def test_faiss_index_parser_handles_synthetic_flat_binary(self):
        import shutil
        import struct
        if not shutil.which("gcc"):
            self.skipTest("gcc not installed")
        with tempfile.TemporaryDirectory() as td:
            d = 768
            # 1) Valid IndexFlatL2 (IxF2), 4 rows
            p_f2 = Path(td) / "flat_l2.index"
            rows_f2 = [float(i + 1) * 0.25 for i in range(4) for _ in range(d)]
            p_f2.write_bytes(b"IxF2" + struct.pack("<iqQQBiQ", d, 4, 0, 0, 1, 1, d * 4) +
                             struct.pack(f"<{d * 4}f", *rows_f2))
            # 2) Valid IndexFlatIP (IxFI), 2 rows
            p_fi = Path(td) / "flat_ip.index"
            rows_fi = [0.5] * (d * 2)
            p_fi.write_bytes(b"IxFI" + struct.pack("<iqQQBiQ", d, 2, 0, 0, 1, 0, d * 2) +
                             struct.pack(f"<{d * 2}f", *rows_fi))
            # 3) Valid IndexIVFFlat (IwFl) with 2 coarse centroids + full ilar (sizes [2, 1] -> 3 rows)
            p_ivf = Path(td) / "ivf_flat.index"
            nlist = 2
            coarse = b"IxF2" + struct.pack("<iqQQBiQ", d, nlist, 0, 0, 1, 1, d * nlist) + struct.pack(f"<{d * nlist}f", *([0.0] * (d * nlist)))
            direct_map = struct.pack("<BQ", 0, 0)
            ilar_hdr = b"ilar" + struct.pack("<qq", nlist, d * 4) + b"full" + struct.pack("<QQQ", nlist, 2, 1)
            list0 = struct.pack(f"<{d * 2}f", *([1.25] * d + [2.5] * d)) + struct.pack("<2q", 10, 11)
            list1 = struct.pack(f"<{d}f", *([3.75] * d)) + struct.pack("<q", 12)
            ivf_hdr = b"IwFl" + struct.pack("<iqQQBiqq", d, 3, 0, 0, 1, 1, nlist, 1)
            p_ivf.write_bytes(ivf_hdr + coarse + direct_map + ilar_hdr + list0 + list1)
            # 4) Truncated/malformed IxF2 and IwFl (must return 0 cleanly, never crash)
            p_bad1 = Path(td) / "bad_trunc.index"
            p_bad1.write_bytes(b"IxF2" + struct.pack("<iqQQBiQ", d, 4, 0, 0, 1, 1, d * 4) + b"\x00" * 64)
            p_bad2 = Path(td) / "bad_magic.index"
            p_bad2.write_bytes(b"XXXX" + b"\x00" * 128)

            harness_c = Path(td) / "faiss_test.c"
            harness_bin = Path(td) / ("faiss_test.exe" if C.IS_WIN else "faiss_test")
            harness_c.write_text(f"""
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include "{(ROOT / "src" / "rvc_engine.h").as_posix()}"

static int run_one(const char *p, int expect_ok, int expect_rows, float expect_v0) {{
    FILE *fp = fopen(p, "rb");
    assert(fp != NULL);
    float *raw = NULL;
    int rows = 0;
    int ok = rvc_load_faiss_index(fp, 768, &raw, &rows);
    fclose(fp);
    if (ok != expect_ok) {{ fprintf(stderr, "%s: ok=%d expect=%d\\n", p, ok, expect_ok); free(raw); return 1; }}
    if (ok) {{
        if (rows != expect_rows) {{ fprintf(stderr, "%s: rows=%d expect=%d\\n", p, rows, expect_rows); free(raw); return 2; }}
        if (fabsf(raw[0] - expect_v0) > 1e-5f) {{ fprintf(stderr, "%s: v0=%f expect=%f\\n", p, raw[0], expect_v0); free(raw); return 3; }}
        free(raw);
    }}
    return 0;
}}

int main(void) {{
    assert(run_one("{p_f2.as_posix()}", 1, 4, 0.25f) == 0);
    assert(run_one("{p_fi.as_posix()}", 1, 2, 0.50f) == 0);
    assert(run_one("{p_ivf.as_posix()}", 1, 3, 1.25f) == 0);
    assert(run_one("{p_bad1.as_posix()}", 0, 0, 0.0f) == 0);
    assert(run_one("{p_bad2.as_posix()}", 0, 0, 0.0f) == 0);
    return 0;
}}
""", encoding="utf-8")
            extra_flags = ["-DWIN32_LEAN_AND_MEAN"] if C.IS_WIN else []
            libs = ["-lm"] if C.IS_WIN else ["-lm", "-ldl", "-lpthread"]
            subprocess.run([
                "gcc", "-O2", *extra_flags, "-isystem", str(ROOT / "third_party"),
                str(harness_c), *libs, "-o", str(harness_bin),
            ], check=True, capture_output=True, text=True)
            subprocess.run([str(harness_bin)], check=True, capture_output=True, text=True)

    def test_rt_ring_self_healing_stall_recovery(self):
        import shutil
        if not shutil.which("gcc"):
            self.skipTest("gcc not installed")
        with tempfile.TemporaryDirectory() as td:
            c_path = Path(td) / "ring_test.c"
            bin_path = Path(td) / ("ring_test.exe" if C.IS_WIN else "ring_test")
            c_path.write_text(f"""
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include "{(ROOT / "src" / "rt_ring.h").as_posix()}"

int main(void) {{
    /* 1) Capture stall recovery: push 3000 samples (62.5 ms) of 220 Hz sine wave, pop 256 -> snaps back to target */
    RtRing cap;
    rt_ring_init(&cap, 256.0);
    float src[3000], dst[256];
    for (int i = 0; i < 3000; i++) src[i] = 0.25f * sinf(2.0f * 3.14159265f * 220.0f * (float)i / 48000.0f);
    assert(rt_ring_push(&cap, src, 3000u, 6144u) == 3000u);
    assert(rt_ring_pop_cap(&cap, dst, 256u, 256u, 1024u, 0) == 256u);
    assert(rt_ring_count(&cap) <= 256u);
    assert(cap.recoveries == 1u);
    for (int i = 0; i < 256; i++) assert(isfinite(dst[i]) && fabsf(dst[i]) <= 0.30f);

    /* 2) Capture silence-opportunistic tightening: 640 samples queued while gate closed -> drops straight to 256 */
    rt_ring_reset(&cap, 256.0);
    float zeros[640] = {{0}};
    rt_ring_push(&cap, zeros, 640u, 6144u);
    assert(rt_ring_pop_cap(&cap, dst, 256u, 256u, 1024u, 1) == 256u);
    assert(rt_ring_count(&cap) == 0u);

    /* 3) Playback Tier-2 silence-opportunistic snap: sustain > target+512 for 30 blocks -> snaps immediately */
    RtRing play;
    rt_ring_init(&play, 512.0);
    float quiet[256] = {{0}};
    rt_ring_push_zeros(&play, 1280u, 6144u); /* +768 excess */
    for (int b = 0; b < 32; b++) {{
        rt_ring_push(&play, quiet, 256u, 6144u);
        rt_ring_pop_play(&play, dst, 256u, 512.0, 512u, 1024u);
    }}
    assert(play.recoveries >= 1u);
    assert(rt_ring_count(&play) <= 768u);

    /* 4) Playback Tier-2 continuous-speech 6 ms Hann crossfade splice: excess > target+1024 snaps click-free */
    rt_ring_reset(&play, 512.0);
    rt_ring_push(&play, src, 2304u, 6144u); /* +1792 excess of active sine speech */
    float prev = 0.0f;
    float max_jump = 0.0f;
    for (int b = 0; b < 36; b++) {{
        rt_ring_push(&play, src + ((b * 256) % 2400), 256u, 6144u);
        rt_ring_pop_play(&play, dst, 256u, 512.0, 512u, 1024u);
        for (int i = 0; i < 256; i++) {{
            assert(isfinite(dst[i]));
            if (b > 2) {{
                float dj = fabsf(dst[i] - prev);
                if (dj > max_jump) max_jump = dj;
            }}
            prev = dst[i];
        }}
    }}
    assert(play.recoveries >= 1u);
    assert(rt_ring_count(&play) <= 768u);
    assert(max_jump < 0.25f); /* smooth Hann splice, no hard step click */

    /* 5) Playback underrun soft fade-out (never hard-clicks to 0) */
    rt_ring_reset(&play, 512.0);
    float dc[256];
    for (int i = 0; i < 256; i++) dc[i] = 0.5f;
    rt_ring_push(&play, dc, 256u, 6144u);
    rt_ring_pop_play(&play, dst, 256u, 512.0, 512u, 1024u);
    rt_ring_pop_play(&play, dst, 256u, 512.0, 512u, 1024u); /* underrun! */
    assert(play.underruns >= 1u);
    assert(dst[0] > 0.45f && dst[255] == 0.0f); /* smooth ramp down over 192 samples */

    /* 6) Playback avail == 1 underrun must NOT cliff-drop to 0 */
    rt_ring_reset(&play, 512.0);
    rt_ring_push(&play, dc, 256u, 6144u);
    rt_ring_pop_play(&play, dst, 256u, 512.0, 512u, 1024u);
    rt_ring_consumer_discard(&play, 512.0);
    play.last_out = 0.5f;
    play.underrun_env = 1.0;
    rt_ring_push(&play, dc, 1u, 6144u);
    assert(rt_ring_count(&play) == 1u);
    rt_ring_pop_play(&play, dst, 256u, 512.0, 512u, 1024u);
    assert(dst[0] > 0.45f && fabsf(dst[1] - dst[0]) < 0.02f && dst[255] == 0.0f);

    /* 7) Consumer-only discard advances rpos to wpos without touching wpos */
    rt_ring_reset(&play, 512.0);
    float ramp[400];
    for (int i = 0; i < 400; i++) ramp[i] = (float)i;
    rt_ring_push(&play, ramp, 400u, 6144u);
    uint32_t wp_before = __atomic_load_n(&play.wpos, __ATOMIC_ACQUIRE);
    rt_ring_consumer_discard(&play, 512.0);
    assert(__atomic_load_n(&play.wpos, __ATOMIC_ACQUIRE) == wp_before);
    assert(rt_ring_count(&play) == 0u);
    assert(fabs(play.fill_ema - 512.0) < 1e-6);

    /* 8) Push overflow increments atomic producer_drops */
    rt_ring_init(&cap, 256.0);
    assert(cap.producer_drops == 0u);
    float blk256[256] = {{0}};
    for (int i = 0; i < 24; i++) assert(rt_ring_push(&cap, blk256, 256u, 6144u) == 256u); /* 6144 exact */
    assert(cap.producer_drops == 0u);
    assert(rt_ring_push(&cap, blk256, 256u, 6144u) == 0u);
    assert(cap.producer_drops == 1u);
    assert(rt_ring_pop_cap(&cap, dst, 256u, 6100u, 8000u, 0) == 256u);
    assert(rt_ring_push(&cap, blk256, 256u, 6000u) == 112u); /* partial push: 6000 - 5888 = 112 */
    assert(cap.producer_drops == 2u);

    /* 9) Playback stereo ASRC with callback n > target_fill (e.g. WASAPI 960 vs 768) must NOT starve/underrun */
    RtRing st_ring;
    rt_ring_init(&st_ring, 768.0);
    float stereo_out[960 * 2];
    float chunk960[960];
    for (int i = 0; i < 960; i++) chunk960[i] = 0.2f * sinf(2.0f * 3.14159265f * 200.0f * (float)i / 48000.0f);
    rt_ring_push(&st_ring, chunk960, 960u, 6144u);
    rt_ring_push(&st_ring, chunk960, 960u, 6144u);
    for (int b = 0; b < 400; b++) {{
        rt_ring_push(&st_ring, chunk960, 960u, 6144u);
        assert(rt_ring_pop_play_stereo(&st_ring, stereo_out, 960u, 1.0f, 768.0, 512u, 1024u) == 960u);
    }}
    assert(st_ring.underruns == 0u);
    return 0;
}}
""", encoding="utf-8")
            subprocess.run(["gcc", "-O2", "-Wall", "-Wextra", "-Werror", str(c_path), "-lm", "-o", str(bin_path)],
                           check=True, capture_output=True, text=True)
            subprocess.run([str(bin_path)], check=True, capture_output=True, text=True)

    @unittest.skipIf(C.IS_WIN, "Linux engine virtual self-capture CLI guard")
    def test_engine_refuses_virtual_self_capture_and_same_in_out(self):
        if not C.ENGINE_BIN.exists():
            self.skipTest("engine binary not built")
        cases = [
            (["--in", "N3K0_VoiceChanger_Mic", "--out", "N3K0_VoiceChanger_Sink"], {}),
            (["--in", "N3K0_VoiceChanger_Sink.monitor", "--out", "N3K0_VoiceChanger_Sink"], {}),
            (["--in", "TestPrefix_Mic", "--out", "TestPrefix_Sink"], {"N3K0_VIRTUAL_PREFIX": "Test Prefix!"}),
            (["--in", "same_dev_name", "--out", "same_dev_name"], {}),
            (["--in", "same_dev_name.monitor", "--out", "same_dev_name"], {}),
        ]
        for args, extra_env in cases:
            env = dict(os.environ, **extra_env)
            r = subprocess.run([str(C.ENGINE_BIN), *args], env=env, capture_output=True, text=True, timeout=5)
            self.assertNotEqual(r.returncode, 0, f"expected refusal for {args}: {r.stderr}")
            self.assertIn("ERROR", r.stderr)

    @unittest.skipIf(C.IS_WIN, "Linux PipeWire routing guards")
    def test_v303_double_voice_guards_and_aec_config(self):
        # 1) ALL_VIRTUAL_NAMES always includes default names even if prefixed
        self.assertIn("N3K0_VoiceChanger_Mic", C.ALL_VIRTUAL_NAMES)
        self.assertIn("N3K0_VoiceChanger_Sink", C.ALL_VIRTUAL_NAMES)
        self.assertIn("N3K0_VoiceChanger_Sink.monitor", C.ALL_VIRTUAL_NAMES)
        self.assertIn("N3K0_VoiceChanger_AEC", C.ALL_VIRTUAL_NAMES)

        # 2) list_sink_writers classifies N3K0 vs stray writers and skips dead PIDs
        my_pid = os.getpid()
        fake_sinks = [{"index": 10, "name": C.VIRTUAL_SINK}]
        fake_inputs = [
            {"index": 1, "sink": 10, "properties": {"application.name": "N3K0 Voice Changer", "node.name": C.PW_OUT_NODE, "application.process.id": str(my_pid)}},
            {"index": 2, "sink": 10, "properties": {"application.name": "Firefox", "node.name": "firefox", "application.process.id": str(my_pid)}},
            {"index": 3, "sink": 10, "properties": {"application.name": "N3K0 Voice Changer", "node.name": C.PW_OUT_NODE, "application.process.id": "99999999"}},
        ]
        with mock.patch.object(audio, "_pid_alive", side_effect=lambda p: p != 99999999):
            writers = audio.list_sink_writers(C.VIRTUAL_SINK, sinks=fake_sinks, sink_inputs=fake_inputs)
        self.assertEqual(len(writers), 2)
        self.assertTrue(writers[0]["is_n3k0"])
        self.assertFalse(writers[1]["is_n3k0"])
        self.assertEqual(writers[1]["app"], "Firefox")

        # 3) evacuate_stray_sink_writers moves only non-N3K0 streams onto a real sink
        with mock.patch.object(audio, "list_sink_writers", return_value=writers), \
             mock.patch.object(audio, "sink_exists", return_value=True), \
             mock.patch.object(audio, "pactl") as pactl_mock:
            moved = audio.evacuate_stray_sink_writers(C.VIRTUAL_SINK, "alsa_output.real_dac")
        self.assertEqual(moved, ["Firefox"])
        pactl_mock.assert_called_once_with("move-sink-input", "2", "alsa_output.real_dac")

        # 4) inspect_virtual_graph flags duplicate_n3k0, stray_writers, self_capture, aec_bad_mon, connected_apps
        fake_sources = [
            {"index": 20, "name": C.VIRTUAL_MIC},
            {"index": 21, "name": f"{C.VIRTUAL_SINK}.monitor"},
        ]
        fake_so = [
            {"index": 50, "source": 20, "properties": {"application.name": "VRChat", "node.name": "vrchat"}},
            {"index": 51, "source": 20, "properties": {"application.name": "N3K0 Voice Changer", "node.name": C.PW_CAP_NODE}},
            {"index": 52, "source": 21, "properties": {"application.name": "PipeWire", "node.name": f"{C.ECHO_MIC}_Mon"}},
        ]
        fake_si_dup = [
            {"index": 1, "sink": 10, "properties": {"application.name": "N3K0 Voice Changer", "node.name": C.PW_OUT_NODE, "application.process.id": str(my_pid)}},
            {"index": 4, "sink": 10, "properties": {"application.name": "N3K0 Voice Changer", "node.name": C.PW_OUT_NODE, "application.process.id": str(my_pid + 1)}},
        ]
        with mock.patch.object(audio, "_pactl_list_json", side_effect=[fake_sources, fake_sinks, fake_so, fake_si_dup]), \
             mock.patch.object(audio, "_pid_alive", return_value=True):
            g = audio.inspect_virtual_graph(my_pid)
        self.assertEqual(g["connected_apps"], ["VRChat"])
        self.assertTrue(g["duplicate_n3k0"])
        self.assertTrue(g["self_capture"])
        self.assertTrue(g["aec_bad_mon"])

        # 5) _pw_relink_capture links ALL stereo output ports into a mono capture port and checks returncode
        pw_o = "alsa_input.usb:capture_FL\nalsa_input.usb:capture_FR\n"
        pw_i = f"{C.PW_CAP_NODE}:input_MONO\n"
        pw_l = f"{C.PW_CAP_NODE}:input_MONO\n  |<- {C.VIRTUAL_MIC}:capture_FL\n"
        calls = []

        def fake_run(cmd, **kw):
            calls.append(cmd)
            m = mock.MagicMock()
            m.returncode = 0
            return m

        with mock.patch("shutil.which", return_value="/usr/bin/pw-link"), \
             mock.patch("subprocess.check_output", side_effect=[pw_o, pw_i, pw_l]), \
             mock.patch("subprocess.run", side_effect=fake_run):
            ok = audio._pw_relink_capture(C.PW_CAP_NODE, {C.VIRTUAL_MIC}, "alsa_input.usb")
        self.assertTrue(ok)
        self.assertIn(["pw-link", "-d", f"{C.VIRTUAL_MIC}:capture_FL", f"{C.PW_CAP_NODE}:input_MONO"], calls)
        self.assertIn(["pw-link", "alsa_input.usb:capture_FL", f"{C.PW_CAP_NODE}:input_MONO"], calls)
        self.assertIn(["pw-link", "alsa_input.usb:capture_FR", f"{C.PW_CAP_NODE}:input_MONO"], calls)

        # 6) ensure_no_feedback with echo_active=True relinks engine capture -> ECHO_MIC, AEC capture -> real_mic
        relink_calls = []
        fake_so_fb = [
            {"index": 60, "source": 20, "properties": {"application.name": "N3K0 Voice Changer", "node.name": C.PW_CAP_NODE, "node.dont-reconnect": "true"}},
            {"index": 61, "source": 20, "properties": {"application.name": "PipeWire", "node.name": f"{C.ECHO_MIC}_Cap", "node.dont-reconnect": "true"}},
        ]
        with mock.patch.object(audio, "_pactl_list_json", side_effect=[fake_sources, fake_so_fb]), \
             mock.patch.object(audio, "source_exists", return_value=True), \
             mock.patch.object(audio, "_pw_relink_capture", side_effect=lambda n, b, t: (relink_calls.append((n, t)), True)[1]):
            n_moved = audio.ensure_no_feedback("alsa_input.real_mic", echo_active=True)
        self.assertEqual(n_moved, 2)
        self.assertEqual(relink_calls, [(C.PW_CAP_NODE, C.ECHO_MIC), (f"{C.ECHO_MIC}_Cap", "alsa_input.real_mic")])

        # 7) EchoCancel.ensure writes mono AEC config with node.dont-fallback and falls back to real sink when default is virtual
        with tempfile.TemporaryDirectory() as td:
            old_dir, old_conf = audio.CONFIG_DIR, audio.ECHO_CONF_PATH
            audio.CONFIG_DIR = Path(td)
            audio.ECHO_CONF_PATH = Path(td) / "echo-cancel-test.conf"
            try:
                fake_proc = mock.MagicMock()
                fake_proc.poll.return_value = None
                ec = audio.EchoCancel()
                with mock.patch.object(audio, "sink_exists", return_value=False), \
                     mock.patch.object(audio, "default_device", return_value=C.VIRTUAL_SINK), \
                     mock.patch.object(audio, "list_devices", return_value=[("alsa_output.real_dac", "Real DAC")]), \
                     mock.patch.object(audio, "source_exists", return_value=True), \
                     mock.patch.object(audio, "spawn_daemon_child", return_value=fake_proc):
                    self.assertTrue(ec.ensure("alsa_input.real_mic", ""))
                conf_txt = audio.ECHO_CONF_PATH.read_text(encoding="utf-8")
                self.assertIn("audio.channels = 1", conf_txt)
                self.assertIn("audio.position = [ MONO ]", conf_txt)
                self.assertIn("node.dont-fallback  = true", conf_txt)
                self.assertIn('"alsa_output.real_dac"', conf_txt)
                self.assertIn("priority.session = 0", conf_txt)
                ec.close()
            finally:
                audio.CONFIG_DIR, audio.ECHO_CONF_PATH = old_dir, old_conf

    @unittest.skipIf(C.IS_WIN, "Linux gcc CLAP plugin smoke test")
    def test_clap_plugin_compiles_and_exports_entry(self):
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
            # Real CLAP 1.2 ABI host harness: params, flags, latency, timed events, zero-fill early returns, NaN guard, odd frames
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
    assert(d && strcmp(d->version, "{C.VERSION}") == 0);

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

    /* 1) Lock-free par_flush updates cached value and hands off to audio thread on next process */
    EvList fl = {{{{0}}, 1}};
    fl.items[0].header = (clap_event_header_t){{sizeof(clap_event_param_value_t), 0, 0, 5, 0}};
    fl.items[0].param_id = 6; /* P_WET */
    fl.items[0].value = 0.75;
    clap_input_events_t fl_ev = {{&fl, ev_size, ev_get}};
    par->flush(p, &fl_ev, NULL);
    double pv = 0.0;
    assert(par->get_value(p, 6, &pv) && fabs(pv - 0.75) < 1e-6);

    float inL[512], inR[512], outL[512], outR[512];
    float *inP[2] = {{inL, inR}}, *outP[2] = {{outL, outR}};
    clap_audio_buffer_t ib = {{inP, NULL, 2, 0, 0}}, ob = {{outP, NULL, 2, 0, 0}};
    assert(p->start_processing(p));

    /* 2) Early-return zero-fill: audio_inputs_count == 0 and in0 == NULL must zero valid outputs */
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

    /* 3) Timed event scheduling (hdr->time) across 512-frame buffer: event at time=0 keeps PSOLA for block 0,
     *    event at time=256 switches to Cepstral for block 1 (verified via latency change callback!) */
    for (int i = 0; i < 512; i++) {{
        float s = 0.2f * sinf(2.0f * 3.14159265f * 200.0f * (float)i / 48000.0f);
        inL[i] = inR[i] = s;
    }}
    EvList timed = {{{{0}}, 2}};
    timed.items[0].header = (clap_event_header_t){{sizeof(clap_event_param_value_t), 0, 0, 5, 0}};
    timed.items[0].param_id = 6; /* P_WET = 1.0 at t=0 */
    timed.items[0].value = 1.0;
    timed.items[1].header = (clap_event_header_t){{sizeof(clap_event_param_value_t), 256, 0, 5, 0}};
    timed.items[1].param_id = 1; /* P_PITCH_MODE = 0 (Cepstral) at t=256 */
    timed.items[1].value = 0.0;
    clap_input_events_t tev = {{&timed, ev_size, ev_get}};
    clap_process_t pr_t = {{0, 512, NULL, &ib, &ob, 1, 1, &tev, NULL}};
    assert(p->process(p, &pr_t) == 1);
    for (int blk = 0; blk < 3; blk++) {{
        clap_process_t pr2 = {{0, 512, NULL, &ib, &ob, 1, 1, NULL, NULL}};
        assert(p->process(p, &pr2) == 1);
        for (int i = 0; i < 512; i++) assert(isfinite(outL[i]) && isfinite(outR[i]));
    }}
    /* Strict CLAP 1.2: active latency change triggers request_restart(); DAW restarts & gets hl->changed() */
    assert(g_cb_req > 0);
    p->on_main_thread(p);
    assert(g_restart_req > 0);
    p->stop_processing(p);
    p->deactivate(p);
    assert(p->activate(p, 48000.0, 64, 1024));
    assert(g_lat_changed > 0);
    assert(lat->get(p) != lat0);
    assert(p->start_processing(p));

    /* 4) Single-channel NaN guard + odd frames_count (137, 333, 1, 0) */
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

    /* 5) reset() preserves real-time host parameters; clap.state save/load into 2nd concurrent instance */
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

    def test_gtcrn_toggle_and_async_load_zero_gap(self):
        ort_lib = self._require_or_skip_ort()
        if ort_lib is None:
            self.skipTest("local ONNX Runtime unavailable")
        self.assertTrue((ROOT / "assets" / "models" / "gtcrn_simple.onnx").is_file())
        SR = 48000
        t = np.arange(SR * 2, dtype=np.float32) / SR
        rng = np.random.default_rng(7)
        sig = (0.18 * np.sin(2.0 * np.pi * 180.0 * t) + 0.08 * np.sin(2.0 * np.pi * 540.0 * t)
               + 0.015 * rng.standard_normal(SR * 2)).astype(np.float32)
        with tempfile.TemporaryDirectory() as td:
            # Part A: mid-stream --set-at denoise 0->1->0 with denoise_mode=1 must NOT emit a zero gap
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

            # Part B: simulate async gtcrn_loader_thread completing mid-stream while Bark DSP fallback is running
            import shutil
            if not C.IS_WIN and shutil.which("gcc"):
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
    /* Start in denoise_mode=1 with gtcrn_tried=1 & available=0 so Bark DSP fallback runs first */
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
            /* Async loader finishes mid-stream with ZERO user parameter change! */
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

    def test_rvc_synthetic_onnx_runtime_load_infer_reset(self):
        ort_lib = self._require_or_skip_ort()
        if ort_lib is None:
            self.skipTest("local ONNX Runtime library unavailable")

        # Pure-Python minimal ONNX opset-13 protobuf builder (no `onnx` package needed)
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

        def _node(ins: list[str], outs: list[str], op: str, attrs: list[bytes] = ()) -> bytes:
            return (b"".join(_f_bytes(1, x.encode()) for x in ins)
                    + b"".join(_f_bytes(2, x.encode()) for x in outs)
                    + _f_bytes(4, op.encode())
                    + b"".join(_f_bytes(5, a) for a in attrs))

        def _model(graph: bytes) -> bytes:
            opset = _f_bytes(1, b"") + _f_var(2, 13)
            return _f_var(1, 7) + _f_bytes(7, graph) + _f_bytes(8, opset)

        # 1) Synthetic ContentVec: source [1, 1, N] -> AveragePool(320,320) -> Transpose(0,2,1) -> feats [1, N//320, 1]
        vec_graph = (
            _f_bytes(1, _node(["source"], ["pooled"], "AveragePool",
                              [_attr_ints("kernel_shape", [320]), _attr_ints("strides", [320])]))
            + _f_bytes(1, _node(["pooled"], ["feats"], "Transpose", [_attr_ints("perm", [0, 2, 1])]))
            + _f_bytes(2, b"synth_vec")
            + _f_bytes(11, _vi("source", 1, [1, 1, "N"]))
            + _f_bytes(12, _vi("feats", 1, [1, "T", 1]))
        )
        # 2) Synthetic RVC v2 voice: phone [1, T, 1] -> Tile([1,1,480]) -> Reshape([1,1,-1]) -> audio [1, 1, 480*T]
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
            sig = (0.25 * np.sin(2.0 * np.pi * 190.0 * t)).astype(np.float32)
            sig.tofile(fi)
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

    @unittest.skipIf(C.IS_WIN, "Linux engine guards & POSIX XDG_RUNTIME_DIR IPC")
    def test_v304_engine_guards_and_ipc_xdg_runtime_dir(self):
        # 1) --set-at in live mode emits a WARN and --mon matching --out emits a WARN
        r = subprocess.run([
            str(ENGINE), "--in", "N3K0_VoiceChanger_Mic", "--out", "N3K0_VoiceChanger_Sink",
            "--mon", "N3K0_VoiceChanger_Sink", "--set-at", "0.5:formant=1.2",
        ], capture_output=True, text=True, timeout=5)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("WARN --set-at is only supported in --offline mode", r.stderr)
        self.assertIn("WARN ignoring --mon", r.stderr)

        # 2) POSIX IPC socket uses 0700 $XDG_RUNTIME_DIR and rejects world/group-accessible dirs
        from n3k0vc import integrations
        import importlib.machinery
        import importlib.util
        ctl_loader = importlib.machinery.SourceFileLoader("n3k0vc_ctl_mod", str(ROOT / "bin" / "n3k0vc-ctl"))
        ctl_spec = importlib.util.spec_from_loader("n3k0vc_ctl_mod", ctl_loader)
        assert ctl_spec is not None
        ctl_mod = importlib.util.module_from_spec(ctl_spec)
        ctl_loader.exec_module(ctl_mod)

        old_xdg = os.environ.get("XDG_RUNTIME_DIR")
        old_ipc = os.environ.get("N3K0_IPC_NAME")
        try:
            with tempfile.TemporaryDirectory(prefix="n3k0rt-") as rt_dir:
                os.chmod(rt_dir, 0o700)
                os.environ["XDG_RUNTIME_DIR"] = rt_dir
                os.environ["N3K0_IPC_NAME"] = "n3k0-test-sock"
                p_int = integrations.ipc_server_name()
                p_ctl = ctl_mod._ipc_server_name()
                self.assertEqual(p_int, os.path.join(rt_dir, "n3k0-test-sock"))
                self.assertEqual(p_int, p_ctl)
                # Unsafe permissions (0755) must fall back to tempfile.gettempdir()
                os.chmod(rt_dir, 0o755)
                self.assertEqual(integrations.ipc_server_name(), os.path.join(tempfile.gettempdir(), "n3k0-test-sock"))
                self.assertEqual(ctl_mod._ipc_server_name(), os.path.join(tempfile.gettempdir(), "n3k0-test-sock"))
        finally:
            if old_xdg is None:
                os.environ.pop("XDG_RUNTIME_DIR", None)
            else:
                os.environ["XDG_RUNTIME_DIR"] = old_xdg
            if old_ipc is None:
                os.environ.pop("N3K0_IPC_NAME", None)
            else:
                os.environ["N3K0_IPC_NAME"] = old_ipc

    def test_v31_mode_switch_clicklessness_and_version_sync(self):
        # 1) Verify version string is synchronized across Python, CMake, CLAP, Installer, Packaging & README
        ver = C.VERSION
        checks = [
            (ROOT / "CMakeLists.txt", f"VERSION {ver}"),
            (ROOT / "plugins" / "clap" / "n3k0_clap.c", f'"{ver}"'),
            (ROOT / "installer" / "n3k0vc.iss", f'AppVersion "{ver}"'),
            (ROOT / "packaging" / "aur" / "PKGBUILD", f"pkgver={ver}"),
            (ROOT / "packaging" / "scoop" / "n3k0-voice-changer.json", f'"version": "{ver}"'),
            (ROOT / "packaging" / "winget" / "N3K0CH1.N3K0VoiceChanger.yaml", f"PackageVersion: {ver}"),
            (ROOT / "README.md", f"v{ver}"),
        ]
        in_git = (ROOT / ".git").exists()
        for fp, needle in checks:
            if not fp.exists() and not in_git and fp.relative_to(ROOT).parts[0] in ("installer", "packaging"):
                continue
            txt = fp.read_text(encoding="utf-8")
            self.assertIn(needle, txt, f"{fp.name} missing expected version marker {needle!r}")

        # 2) Mid-stream Bark toggle, voice_mode flip & FlashSR toggle must have zero NaNs and zero silence dropouts
        SR = 48000
        t = np.arange(SR * 2, dtype=np.float32) / SR
        sig = (0.20 * np.sin(2.0 * np.pi * 175.0 * t) + 0.08 * np.sin(2.0 * np.pi * 525.0 * t)).astype(np.float32)
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            sig.tofile(fi)
            base_args = [
                str(ENGINE), "--offline", fi, fo,
                "--set", "auto_gate=0", "--set", "gate=-90", "--set", "auto_level=0", "--set", "comp=0",
                "--set", "denoise_mode=0", "--set", "denoise=0.0",
                "--set-at", "0.5:denoise=0.85", "--set-at", "1.0:voice_mode=1", "--set-at", "1.4:denoise=0.0",
            ]
            r = subprocess.run(base_args, capture_output=True, text=True, check=True)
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


class OffscreenUITests(unittest.TestCase):
    """Headless Qt UI tests exercising MainWindow(demo=True) with QT_QPA_PLATFORM=offscreen."""

    @classmethod
    def setUpClass(cls):
        os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
        if C.IS_WIN and os.environ.get("QT_QPA_PLATFORM") == "offscreen":
            win_fonts = Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts"
            if win_fonts.is_dir():
                os.environ.setdefault("QT_QPA_FONTDIR", str(win_fonts))
        try:
            from PySide6.QtWidgets import QApplication
        except ImportError as exc:
            raise unittest.SkipTest(f"PySide6 not available: {exc}")
        cls.QApplication = QApplication
        cls.app = QApplication.instance() or QApplication(["unit_test"])
        from n3k0vc import theme
        theme.FONT_FAMILY = theme.pick_font_family()
        theme.MONO_FAMILY = theme.pick_mono_family()
        theme.set_theme("auto", 0)
        cls.app.setFont(theme.font(10))
        cls.app.setStyleSheet(theme.stylesheet((C.ASSETS / "chevron.svg").as_posix()))

    def _make_window(self, td: str | None = None):
        from n3k0vc import theme
        from n3k0vc.main_window import MainWindow
        owned_td = tempfile.TemporaryDirectory() if td is None else None
        base = Path(owned_td.name if owned_td is not None else td)
        old_vals = (C.CONFIG_DIR, C.CONFIG_PATH, C.RECORD_DIR, C.RVC_MODELS_DIR, C.RVC_VOICES_DIR,
                    C.LOCK_PATH, C.ECHO_CONF_PATH, theme.ACTIVE_MODE, theme.ACTIVE_THEME_NAME)
        C.CONFIG_DIR = base
        C.CONFIG_PATH = base / "config.json"
        C.RECORD_DIR = base / "recordings"
        C.RVC_MODELS_DIR = base / "models" / "rvc"
        C.RVC_VOICES_DIR = base / "models" / "rvc" / "voices"
        C.LOCK_PATH = base / "instance.lock"
        C.ECHO_CONF_PATH = base / "echo-cancel.conf"
        theme.set_theme("auto", 0)
        self.app.setStyleSheet(theme.stylesheet((C.ASSETS / "chevron.svg").as_posix()))
        win = MainWindow(demo=True)
        win.demo_timer.stop()

        def cleanup():
            win.shutdown()
            win.close()
            (C.CONFIG_DIR, C.CONFIG_PATH, C.RECORD_DIR, C.RVC_MODELS_DIR, C.RVC_VOICES_DIR,
             C.LOCK_PATH, C.ECHO_CONF_PATH, old_mode, old_theme) = old_vals
            theme.set_theme(old_theme, old_mode)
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
        try:
            with mock.patch.object(audio, "default_device", return_value=C.VIRTUAL_MIC), \
                 mock.patch.object(win.toast, "show_message") as toast_mock:
                win._apply_default_mic(True)
                toast_mock.assert_called_once()
                self.assertIn("already the system default", toast_mock.call_args[0][0])
        finally:
            win.demo = True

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

    def test_v301_regressions_ui_ipc_and_cli(self):
        from PySide6.QtCore import QEventLoop, QTimer
        from n3k0vc import theme
        from n3k0vc.integrations import LocalIPCServer

        win = self._make_window()
        # 1) Theme stylesheet covers dialogs, MiniHUD, IconBtn, and disabled Value pills
        qss = theme.stylesheet((C.ASSETS / "chevron.svg").as_posix())
        for sel in ("QDialog, QMessageBox, QInputDialog", "#MiniHUD", "QPushButton#IconBtn", "#Value:disabled"):
            self.assertIn(sel, qss)

        # 2) Compact Mode shrinks cleanly even when toggled while viewing Voice Studio (workspace 1)
        win.resize(1320, 820)
        win.switch_workspace(1)
        self.app.processEvents()
        win.compact_btn.setChecked(True)
        self.app.processEvents()
        self.assertEqual(win.ws_stack.currentIndex(), 0)
        self.assertLessEqual(win.minimumSizeHint().width(), 470)
        self.assertLessEqual(win.width(), 470)
        win.compact_btn.setChecked(False)
        self.app.processEvents()

        # 3) Coach workspace refuses to start when engine is stopped (emits toast, stays inactive)
        win._set_state("stopped")
        with mock.patch.object(win.toast, "show_message") as toast_mock:
            win.coach_ws._toggle_session()
            self.assertFalse(win.coach_ws._active)
            toast_mock.assert_called_once()

        # 4) Take History click while recording must NOT overwrite active recording paths
        orig_rec = C.RECORD_DIR / "prev.wav"
        win.last_recording = orig_rec
        win.rec_win_active = True
        win._on_take_selected(str(C.RECORD_DIR / "other.wav"), "")
        self.assertEqual(win.last_recording, orig_rec)
        win.rec_win_active = False

        # 5) LocalIPCServer + send_ipc_command + bin/n3k0vc-ctl (--help & live socket roundtrip)
        sock_name = f"n3k0-ut-{os.getpid()}"
        old_env = os.environ.get("N3K0_IPC_NAME")
        os.environ["N3K0_IPC_NAME"] = sock_name
        received: list[str] = []
        srv = LocalIPCServer(lambda: {"state": "live", "version": C.VERSION}, win)
        srv.commandReceived.connect(received.append)
        try:
            self.assertTrue(srv.start(), "LocalIPCServer failed to start")
            # Run send_ipc_command in background thread while event loop pumps LocalIPCServer
            res_holder: list[str | None] = []
            loop = QEventLoop()

            def _cli_probe():
                r_help = subprocess.run([sys.executable, str(ROOT / "bin" / "n3k0vc-ctl"), "--help"],
                                        capture_output=True, text=True, check=True)
                assert "n3k0vc-ctl status" in r_help.stdout
                # On POSIX use system python3 (proving zero PySide6 dependency via AF_UNIX);
                # on Windows use sys.executable so n3k0vc-ctl runs its own QCoreApplication event loop.
                cli_py = ("/usr/bin/python3" if (not C.IS_WIN and os.path.exists("/usr/bin/python3"))
                          else sys.executable)
                r_st = subprocess.run([cli_py, str(ROOT / "bin" / "n3k0vc-ctl"), "status"],
                                      capture_output=True, text=True, timeout=6)
                r_cmd = subprocess.run([cli_py, str(ROOT / "bin" / "n3k0vc-ctl"), "bypass", "on"],
                                       capture_output=True, text=True, timeout=6)
                res_holder.extend([r_st.stdout.strip(), r_cmd.stdout.strip()])

            import threading
            t = threading.Thread(target=_cli_probe, daemon=True)
            t.start()
            poll = QTimer()
            poll.setInterval(20)
            poll.timeout.connect(lambda: loop.quit() if not t.is_alive() else None)
            poll.start()
            QTimer.singleShot(12000, loop.quit)
            loop.exec()
            poll.stop()
            t.join(timeout=2.0)
            self.app.processEvents()
            self.assertEqual(len(res_holder), 2)
            st_obj = json.loads(res_holder[0] or "{}")
            self.assertEqual(st_obj.get("version"), C.VERSION)
            self.assertIn('"ok":true', res_holder[1] or "")
            self.assertIn("bypass on", received)
        finally:
            srv.stop()
            if old_env is None:
                os.environ.pop("N3K0_IPC_NAME", None)
            else:
                os.environ["N3K0_IPC_NAME"] = old_env

    def test_v303_ui_lifecycle_and_audit_regressions(self):
        from PySide6.QtCore import QEventLoop, Qt, QTimer
        win = self._make_window()

        # 1) _status_dict zeroes telemetry when not live
        win._last_meter = {"f0": 150.0, "f0_out": 210.0, "lat": 85.0}
        win.state = "stopped"
        st = win._status_dict()
        self.assertEqual((st["f0_in"], st["f0_out"], st["lat_ms"]), (0.0, 0.0, 0.0))

        # 2) OSC / IPC control commands normalize float/bool mode and uppercase TOGGLE
        win._handle_control_cmd("mode 1.0")
        self.assertEqual(win.voice_mode_seg.value(), C.MODE_MASC)
        win._handle_control_cmd("mode False")
        self.assertEqual(win.voice_mode_seg.value(), C.MODE_FEM)
        win._handle_control_cmd("mode True")
        self.assertEqual(win.voice_mode_seg.value(), C.MODE_MASC)
        win._handle_control_cmd("mode 0.0")
        self.assertEqual(win.voice_mode_seg.value(), C.MODE_FEM)
        was_byp = win.bypass_btn.isChecked()
        win._handle_control_cmd("bypass TOGGLE")
        self.assertEqual(win.bypass_btn.isChecked(), not was_byp)

        # 3) MiniHUDWindow close syncs hud_btn & cfg['hud_visible']
        win.hud_btn.setChecked(True)
        self.assertIsNotNone(win._hud)
        self.assertTrue(win.cfg["hud_visible"])
        win._hud.close()
        self.assertFalse(win.hud_btn.isChecked())
        self.assertFalse(win.cfg["hud_visible"])

        # 4) Reduced motion updates BOTH Live Stage and Voice Coach PitchGraph timer intervals
        win.show()
        win.switch_workspace(0)
        win.graph.set_live(True)
        win._on_reduced_motion(True)
        self.assertEqual(win.graph.timer.interval(), 100)
        win._on_reduced_motion(False)
        self.assertEqual(win.graph.timer.interval(), 33)
        win.switch_workspace(3)
        win.coach_ws.pitch_graph.set_live(True)
        win._on_reduced_motion(True)
        self.assertEqual(win.coach_ws.pitch_graph.timer.interval(), 100)
        win._on_reduced_motion(False)
        self.assertEqual(win.coach_ws.pitch_graph.timer.interval(), 33)

        # 5) Audition takes resolve their paired -original.wav for [A/B ready]
        C.RECORD_DIR.mkdir(parents=True, exist_ok=True)
        orig = C.RECORD_DIR / "sample-20261222-120000-original.wav"
        aud = C.RECORD_DIR / "audition-sample-20261222-120000-120500-123.wav"
        orig.write_bytes(b"RIFF")
        aud.write_bytes(b"RIFF")
        win.test_ws.refresh_takes()
        items = [win.test_ws.take_list.item(i) for i in range(win.test_ws.take_list.count())]
        aud_item = next((it for it in items if aud.name in it.text()), None)
        self.assertIsNotNone(aud_item)
        self.assertIn("[A/B ready]", aud_item.text())
        self.assertEqual(aud_item.data(Qt.ItemDataRole.UserRole), (str(aud), str(orig)))

        # 6) _restore_param_snapshot clears custom preset selection
        win._mode_custom_map()["MyVoice"] = {k: float(win.rows[k].value()) for k in C.PRESET_KEYS}
        win._refresh_custom_presets()
        idx = win.custom_combo.findData("MyVoice")
        self.assertGreater(idx, 0)
        win.custom_combo.setCurrentIndex(idx)
        win._restore_param_snapshot({k: float(win.rows[k].value()) for k in C.PRESET_KEYS}, "Medium")
        self.assertEqual(win.custom_combo.currentIndex(), 0)

        # 7) stop() during in-flight restart (close_echo=False) still closes EchoCancel
        if not C.IS_WIN:
            win.demo = False
            try:
                fake_echo_close = mock.MagicMock()
                with mock.patch.object(win, "_close_echo_async", fake_echo_close), \
                     mock.patch.object(type(win.echo), "active", new_callable=mock.PropertyMock, return_value=True):
                    win._desired_state = "stopped"
                    win._run_async_stop(None, close_echo=False)
                    loop = QEventLoop()
                    QTimer.singleShot(300, loop.quit)
                    loop.exec()
                    fake_echo_close.assert_called_once()
            finally:
                win.demo = True

        # 8) _apply_default_mic(False) falls back when prev_default_source was unplugged and clears it
        if not C.IS_WIN:
            win.demo = False
            try:
                win.prev_default_source = "alsa_input.unplugged_mic"
                win.cfg["prev_default_source"] = "alsa_input.unplugged_mic"
                win.sources = [("alsa_input.live_mic", "Live Mic")]
                win._fill(win.in_combo, win.sources, "alsa_input.live_mic")
                with mock.patch.object(audio, "default_device", return_value=C.VIRTUAL_MIC), \
                     mock.patch.object(audio, "source_exists", side_effect=lambda n: n == "alsa_input.live_mic"), \
                     mock.patch.object(audio, "set_default_source") as set_def:
                    win._apply_default_mic(False)
                set_def.assert_called_once_with("alsa_input.live_mic")
                self.assertIsNone(win.prev_default_source)
                self.assertEqual(win.cfg["prev_default_source"], "")
            finally:
                win.demo = True

        # 9) shutdown() does NOT detach virtual clients or reset default mic when vmic is not owned
        if not C.IS_WIN:
            win2 = self._make_window()
            win2.demo = False
            win2.prev_default_source = None
            with mock.patch.object(audio, "detach_virtual_clients") as detach_mock, \
                 mock.patch.object(audio, "default_device", return_value=C.VIRTUAL_MIC), \
                 mock.patch.object(audio, "set_default_source") as set_def_mock:
                win2.shutdown()
            detach_mock.assert_not_called()
            set_def_mock.assert_not_called()

    def test_v304_ui_backup_set_default_mic_async_import_and_toctou(self):
        from PySide6.QtCore import QEventLoop, QTimer
        win = self._make_window()

        # 1) _import_full_backup syncs real config key 'set_default_mic' while live
        with tempfile.TemporaryDirectory() as td:
            bk_on = Path(td) / "on.n3k0profile"
            bk_off = Path(td) / "off.n3k0profile"
            cfg_on = dict(win.cfg, set_default_mic=True)
            cfg_off = dict(win.cfg, set_default_mic=False)
            C.export_full_profile(bk_on, cfg_on)
            C.export_full_profile(bk_off, cfg_off)

            win.demo = False
            win.state = "live"
            try:
                with mock.patch("n3k0vc.main_window.QFileDialog.getOpenFileName", return_value=(str(bk_on), "")), \
                     mock.patch.object(win, "_apply_default_mic") as apply_dm, \
                     mock.patch.object(win, "_on_api_toggled"), \
                     mock.patch.object(win, "_on_osc_toggled"), \
                     mock.patch.object(win, "_on_tray_toggle"):
                    win._import_full_backup()
                apply_dm.assert_called_once_with(True)
                self.assertTrue(win.cfg["set_default_mic"])

                win.prev_default_source = "alsa_input.orig"
                with mock.patch("n3k0vc.main_window.QFileDialog.getOpenFileName", return_value=(str(bk_off), "")), \
                     mock.patch.object(win, "_apply_default_mic") as apply_dm2, \
                     mock.patch.object(win, "_on_api_toggled"), \
                     mock.patch.object(win, "_on_osc_toggled"), \
                     mock.patch.object(win, "_on_tray_toggle"):
                    win._import_full_backup()
                apply_dm2.assert_called_once_with(False)
                self.assertFalse(win.cfg["set_default_mic"])
            finally:
                win.state = "stopped"
                win.prev_default_source = None
                win.demo = True

        # 2) _restore_persona_profile ignores corrupt/non-finite types instead of raising
        win.cfg["persona_profiles"] = {
            "bad.onnx": {
                "rvc_pitch_st": "not-a-number",
                "rvc_protect": float("nan"),
                "rvc_target_hz": 9999.0,
                "rvc_auto_pitch": "yes",
                "rvc_sid": True,
            }
        }
        win.persona_tab._restore_persona_profile("/tmp/bad.onnx")
        self.assertAlmostEqual(win.cfg["rvc_target_hz"], 320.0, places=3)
        self.assertIsInstance(win.cfg["rvc_auto_pitch"], bool)
        self.assertIsInstance(win.cfg["rvc_sid"], int)

        # 3) TOCTOU stat() disappearance during refresh_takes & refresh_models must not raise
        C.RECORD_DIR.mkdir(parents=True, exist_ok=True)
        w1 = C.RECORD_DIR / "keep.wav"
        w2 = C.RECORD_DIR / "vanish.wav"
        w1.write_bytes(b"RIFF")
        w2.write_bytes(b"RIFF")
        orig_stat = Path.stat

        def flaky_stat(self_p, *a, **kw):
            if self_p.name in ("vanish.wav", "vanish.onnx"):
                raise FileNotFoundError(self_p)
            return orig_stat(self_p, *a, **kw)

        with mock.patch.object(Path, "stat", flaky_stat):
            win.test_ws.refresh_takes()
        self.assertEqual(win.test_ws.take_list.count(), 1)
        self.assertIn("keep.wav", win.test_ws.take_list.item(0).text())

        C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
        v1 = C.RVC_VOICES_DIR / "keep.onnx"
        v2 = C.RVC_VOICES_DIR / "vanish.onnx"
        v1.write_bytes(b"ONNX")
        v2.write_bytes(b"ONNX")
        with mock.patch.object(Path, "stat", flaky_stat):
            win.persona_tab.refresh_models()
        self.assertEqual(len(win.persona_tab._voices), 1)
        self.assertEqual(win.persona_tab._voices[0].name, "keep.onnx")

        # 4) Async Persona import copies via AsyncWorker off the GUI thread and updates rvc_voice_path
        with tempfile.TemporaryDirectory() as td:
            src_v = Path(td) / "async_voice.onnx"
            src_v.write_bytes(b"FAKE-ONNX-PAYLOAD")
            loop = QEventLoop()
            done_flag = []

            def on_dirty():
                done_flag.append(True)
                loop.quit()

            win.persona_tab.configDirty.connect(on_dirty)
            win.persona_tab._start_import_files([src_v], single_voice=True)
            QTimer.singleShot(3000, loop.quit)
            loop.exec()
            self.assertTrue(done_flag, "async Persona import did not complete")
            dst_v = C.RVC_VOICES_DIR / "async_voice.onnx"
            self.assertTrue(dst_v.is_file())
            self.assertEqual(dst_v.read_bytes(), b"FAKE-ONNX-PAYLOAD")
            self.assertEqual(win.cfg["rvc_voice_path"], str(dst_v))
            self.assertTrue(win.persona_tab.import_btn.isEnabled())

    def test_rvc_base_downloader_verifies_sha256(self):
        import hashlib
        import io
        from n3k0vc import rvc_tab

        payload = b"N3K0-SYNTHETIC-MODEL-DATA" * 128
        good_sha = hashlib.sha256(payload).hexdigest()
        bad_sha = "0" * 64

        class FakeResp:
            def __init__(self, data: bytes):
                self._buf = io.BytesIO(data)
                self.headers = {"Content-Length": str(len(data))}

            def read(self, n: int = -1) -> bytes:
                return self._buf.read(n)

            def close(self) -> None:
                self._buf.close()

            def __enter__(self):
                return self

            def __exit__(self, *_a):
                self.close()

        with tempfile.TemporaryDirectory() as td:
            m_dir = Path(td) / "rvc"
            v_dir = m_dir / "voices"
            fname = "fake_vec.onnx"
            with mock.patch.object(C, "RVC_MODELS_DIR", m_dir), \
                 mock.patch.object(C, "RVC_VOICES_DIR", v_dir), \
                 mock.patch.dict(rvc_tab.MIN_BASE_SIZES, {fname: 64}, clear=False):
                # 1) Mismatched SHA-256 must fail, delete .part, and never create dst
                with mock.patch.object(C, "RVC_BASE_DOWNLOADS", [(fname, "https://example.invalid/m.onnx", "test", bad_sha)]), \
                     mock.patch("urllib.request.urlopen", return_value=FakeResp(payload)):
                    dl = rvc_tab.BaseModelDownloader()
                    results = []
                    dl.finished_ok.connect(lambda ok, msg: results.append((ok, msg)))
                    dl.run()
                    dl._deliver()
                    self.assertEqual(len(results), 1)
                    self.assertFalse(results[0][0])
                    self.assertIn("SHA-256 checksum mismatch", results[0][1])
                    self.assertFalse((m_dir / fname).exists())
                    self.assertFalse((m_dir / fname).with_suffix(".onnx.part").exists())

                # 2) Matching SHA-256 succeeds and atomically installs dst
                with mock.patch.object(C, "RVC_BASE_DOWNLOADS", [(fname, "https://example.invalid/m.onnx", "test", good_sha)]), \
                     mock.patch("urllib.request.urlopen", return_value=FakeResp(payload)):
                    dl2 = rvc_tab.BaseModelDownloader()
                    results2 = []
                    dl2.finished_ok.connect(lambda ok, msg: results2.append((ok, msg)))
                    dl2.run()
                    dl2._deliver()
                    self.assertEqual(len(results2), 1)
                    self.assertTrue(results2[0][0], results2[0][1])
                    self.assertTrue((m_dir / fname).is_file())
                    self.assertEqual((m_dir / fname).read_bytes(), payload)

    def test_v31_layout_zero_clipping_coach_calib_takes_and_integrations(self):
        import urllib.request
        from PySide6.QtCore import QEventLoop, QTimer
        from PySide6.QtWidgets import QDialog
        from n3k0vc.dialogs import CalibrationDialog, build_diagnostics_report

        win = self._make_window()
        win.show()
        win.resize(1140, 740)
        self.app.processEvents()

        # 1) All 6 workspaces fit 1140x740 cleanly with ZERO Live Stage scrollbar & Mute kept in Compact Mode
        from PySide6.QtGui import QFontDatabase, QFontInfo
        msh = win.minimumSizeHint()
        has_fonts = bool(QFontDatabase.families()) and bool(QFontInfo(win.font()).family())
        diag = (f"min={msh.width()}x{msh.height()} topbar={win.topbar.minimumSizeHint().width()} "
                f"stage={win.ws_stack.widget(0).minimumSizeHint().width()} "
                f"bottom={win.bottom_strip.minimumSizeHint().width()} "
                f"font={QFontInfo(win.font()).family()!r} families={len(QFontDatabase.families())}")
        # Windows Qt offscreen QPA falls back to wide fixed stub glyphs when no system font backend is loaded
        self.assertLessEqual(msh.width(), 1140 if has_fonts else 1420, diag)
        self.assertLessEqual(msh.height(), 740, diag)
        for idx in range(6):
            win.switch_workspace(idx)
            self.app.processEvents()
            pm = win.grab()
            self.assertFalse(pm.isNull())
            if idx == 0:
                self.assertEqual(win.left_scroll.verticalScrollBar().maximum(), 0)
        win.switch_workspace(0)
        win.compact_btn.setChecked(True)
        self.app.processEvents()
        self.assertTrue(win.mute_btn.isVisibleTo(win))
        self.assertLessEqual(win.width(), 470 if has_fonts else 560, diag)
        win.compact_btn.setChecked(False)
        self.app.processEvents()

        # 2) Coach preserves pre-session bypass, updates connected-apps notice, respects manual bypass & auto-stops on leaving WS 3
        win.switch_workspace(3)
        win.bypass_btn.setChecked(True)
        win.coach_ws._toggle_session()
        self.assertTrue(win.coach_ws._active)
        win.switch_workspace(0)
        self.assertFalse(win.coach_ws._active)
        self.assertTrue(win.bypass_btn.isChecked(), "Coach cleared user's pre-existing bypass!")

        win.bypass_btn.setChecked(False)
        win.switch_workspace(3)
        win.coach_ws._toggle_session()
        self.assertTrue(win.bypass_btn.isChecked())
        self.assertTrue(win.coach_ws.notice_bar.isVisibleTo(win), "Coach bypass safety banner did not show immediately")
        win.switch_workspace(0)
        self.assertFalse(win.coach_ws._active)
        self.assertFalse(win.bypass_btn.isChecked(), "Coach failed to restore bypass=False on exit!")

        # Manual bypass toggle during Coach clears _coach_forced_bypass so stopping Coach respects user's override
        win.switch_workspace(3)
        win.coach_ws._toggle_session()
        self.assertTrue(win.bypass_btn.isChecked())
        win.bypass_btn.setChecked(False)
        win.bypass_btn.setChecked(True)
        win.switch_workspace(0)
        self.assertTrue(win.bypass_btn.isChecked())
        win.bypass_btn.setChecked(False)

        # 3) Calibration Cancel restores snapshotted voice profile AND restarts live engine cleanly
        win.cfg.update(f0_est=122.5, timbre_est=1255.0, h12_est=6.4, profile_conf=0.92)
        win.demo = False
        try:
            with mock.patch.object(win, "restart") as restart_mock:
                win.start_calibration()
                self.assertIsNotNone(win._calib_dialog)
                self.assertEqual(win.cfg["f0_est"], 0.0)
                win._calib_dialog.reject()
                self.app.processEvents()
                restart_mock.assert_called_once()
            self.assertAlmostEqual(win.cfg["f0_est"], 122.5, places=1)
            self.assertAlmostEqual(win.cfg["timbre_est"], 1255.0, places=0)
            self.assertAlmostEqual(win.cfg["h12_est"], 6.4, places=1)
        finally:
            win.demo = True

        # 4) Diagnostics redacts home path and OS username
        fake_home = str(Path.home())
        rep = build_diagnostics_report(win.cfg, "live", {}, [], [f"ERR loading {fake_home}/secret.onnx"])
        self.assertNotIn(fake_home, rep)
        self.assertIn("<HOME>/secret.onnx", rep)

        # 5) Test Lab: deleting an audition take preserves shared -original.wav; play_sample(dry=True) never plays another take's dry
        C.RECORD_DIR.mkdir(parents=True, exist_ok=True)
        base_wet = C.RECORD_DIR / "sample-20261223-100000-000.wav"
        base_dry = C.RECORD_DIR / "sample-20261223-100000-000-original.wav"
        aud_wet = C.RECORD_DIR / "audition-sample-20261223-100000-000-100500-123.wav"
        unpaired = C.RECORD_DIR / "solo.wav"
        for f in (base_wet, base_dry, aud_wet, unpaired):
            f.write_bytes(b"RIFF")
        win._on_delete_take(str(aud_wet), str(base_dry))
        self.assertFalse(aud_wet.exists())
        self.assertTrue(base_dry.exists(), "Deleting audition take deleted shared -original.wav!")
        win.last_recording = unpaired
        win.last_dry_recording = None
        with mock.patch.object(win.toast, "show_message") as tm:
            self.assertFalse(win.play_sample(dry=True))
            self.assertIn("paired original", tm.call_args[0][0])

        # 6) Control commands return (ok, msg), support case-insensitive presets, flashsr & workspace exits Simple Mode
        win.simple_btn.setChecked(True)
        ok_p, _ = win._handle_control_cmd("preset strong")
        self.assertTrue(ok_p)
        self.assertEqual(win.cfg["preset"], "Strong")
        ok_f, _ = win._handle_control_cmd("flashsr on")
        self.assertTrue(ok_f)
        self.assertTrue(win.neural_toggle.toggle.isChecked())
        ok_w, _ = win._handle_control_cmd("workspace 1")
        self.assertTrue(ok_w)
        self.assertFalse(win.simple_btn.isChecked())
        self.assertEqual(win.ws_stack.currentIndex(), 1)
        ok_bad, err_msg = win._handle_control_cmd("bogus_cmd")
        self.assertFalse(ok_bad)
        self.assertIn("unknown", err_msg)

        # 7) Synchronous HTTP /cmd updates /status before returning
        win.demo = False
        try:
            win._on_api_toggled(True, 0)
            self.assertIsNotNone(win._api)
            port = win._api.port
            self.assertGreater(port, 0)
            out_box: list[tuple[int, dict, dict]] = []
            loop = QEventLoop()

            def _http_probe():
                req = urllib.request.Request(
                    f"http://127.0.0.1:{port}/cmd",
                    data=b'{"cmd":"preset Light"}',
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=3) as r1:
                    c1 = r1.status
                    j1 = json.loads(r1.read().decode("utf-8"))
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/status", timeout=3) as r2:
                    j2 = json.loads(r2.read().decode("utf-8"))
                out_box.append((c1, j1, j2))

            import threading
            t = threading.Thread(target=_http_probe, daemon=True)
            t.start()
            poll = QTimer()
            poll.setInterval(15)
            poll.timeout.connect(lambda: loop.quit() if not t.is_alive() else None)
            poll.start()
            QTimer.singleShot(5000, loop.quit)
            loop.exec()
            poll.stop()
            t.join(timeout=2.0)
            self.assertEqual(len(out_box), 1)
            self.assertEqual(out_box[0][0], 200)
            self.assertTrue(out_box[0][1]["ok"])
            self.assertEqual(out_box[0][2]["preset"], "Light")
            # Switching HTTP API to a busy port keeps the active server & reverts spinbox instead of disabling UI
            import socket
            blocker = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            try:
                blocker.bind(("127.0.0.1", 0))
                blocker.listen(1)
                busy_p = blocker.getsockname()[1]
                win._on_api_toggled(True, busy_p)
                self.assertEqual(win._api.port, port)
                self.assertTrue(win.cfg["ws_enable"])
                self.assertEqual(win.cfg["ws_port"], port)
                self.assertEqual(win.system_ws.api_port.value(), port)
            finally:
                blocker.close()
        finally:
            if win._api is not None:
                win._api.stop()
            win.demo = True

        # 8) Setup Wizard mic selection refreshes stale device list for hotplugged mic
        win.demo = False
        try:
            with mock.patch.object(audio, "list_devices", return_value=[("hotplug_usb_mic", "Hotplugged USB Mic")]), \
                 mock.patch.object(audio, "default_device", return_value=""):
                win._wizard_select_mic("hotplug_usb_mic")
            self.assertEqual(win.in_combo.currentData(), "hotplug_usb_mic")
        finally:
            win.demo = True


if __name__ == "__main__":
    argv = list(sys.argv)
    mode = None
    for flag in ("--fast", "--qt"):
        if flag in argv:
            mode = flag
            argv.remove(flag)
    if mode == "--fast":
        argv = [argv[0], "AudioHelperTests", "ConfigTests", "EngineCLITests", *argv[1:]]
    elif mode == "--qt":
        argv = [argv[0], "OffscreenUITests", *argv[1:]]
    unittest.main(argv=argv, verbosity=2)
