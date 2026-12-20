"""Fast hermetic unit tests (no audio hardware, no PipeWire daemon, no Qt display needed)."""
import json
import os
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
    def test_legacy_v2_migration_with_crossover(self):
        with tempfile.TemporaryDirectory() as td:
            old_p = C.CONFIG_PATH
            try:
                p = Path(td) / "config.json"
                p.write_text(json.dumps({
                    "config_version": 2, "preset": "Medium", "formant": 1.13, "target_hz": 180.0,
                    "pitch_st": 6.0, "max_st": 8.0, "crossover": 5000.0, "body": -3.0,
                    "eq_pres": 1.5, "eq_sib": -0.5, "eq_air": 1.5, "comp": 0.5,
                }))
                C.CONFIG_PATH = p
                cfg = C.load()
                self.assertEqual(cfg["config_version"], 4)
                self.assertAlmostEqual(cfg["formant"], 1.19, places=6)
                self.assertNotIn("crossover", cfg)
                self.assertNotIn("crossover", C.TONE_KEYS)
                self.assertNotIn("crossover", C.PRESET_KEYS)
            finally:
                C.CONFIG_PATH = old_p

    def test_sanitizes_virtual_device_names(self):
        for bad in (C.VIRTUAL_MIC, C.VIRTUAL_SINK, f"{C.VIRTUAL_SINK}.monitor", C.ECHO_MIC):
            with tempfile.TemporaryDirectory() as td:
                old_p = C.CONFIG_PATH
                try:
                    p = Path(td) / "config.json"
                    p.write_text(json.dumps({"input_device": bad, "prev_default_source": bad}))
                    C.CONFIG_PATH = p
                    cfg = C.load()
                    self.assertEqual(cfg["input_device"], "")
                    self.assertEqual(cfg["prev_default_source"], "")
                finally:
                    C.CONFIG_PATH = old_p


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


class EngineCLITests(unittest.TestCase):
    @unittest.skipIf(C.IS_WIN, "Linux self-capture refuse list")
    def test_refuses_self_capture_virtual_devices(self):
        for bad in (C.VIRTUAL_MIC, C.VIRTUAL_SINK, f"{C.VIRTUAL_SINK}.monitor"):
            r = subprocess.run([str(ENGINE), "--in", bad, "--out", C.VIRTUAL_SINK],
                               capture_output=True, text=True)
            self.assertEqual(r.returncode, 2)
            self.assertIn("refusing to capture own virtual device", r.stderr)

    def test_warns_on_unknown_and_excess_set_at(self):
        with tempfile.TemporaryDirectory() as td:
            fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
            np.zeros(4096, dtype=np.float32).tofile(fi)
            cmd = [str(ENGINE), "--offline", fi, fo, "--set-at", "0.0:typo_key=1"]
            for idx in range(33):
                cmd += ["--set-at", f"0.0:wet=1"]
            r = subprocess.run(cmd, capture_output=True, text=True, check=True)
            self.assertIn("WARN ignored invalid --set-at 'typo_key=1'", r.stderr)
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


if __name__ == "__main__":
    unittest.main(verbosity=2)
