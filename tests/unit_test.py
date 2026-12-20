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
                C.save(cfg)
                saved = json.loads(p.read_text())
                self.assertEqual(saved["config_version"], 4)
                self.assertNotIn("crossover", saved)
            finally:
                C.CONFIG_PATH = old_p

    def test_legacy_v2_migration_corrupt_crossover(self):
        for bad_xo in ("abc", None, [5000], True, float("inf")):
            with tempfile.TemporaryDirectory() as td:
                old_p = C.CONFIG_PATH
                try:
                    p = Path(td) / "config.json"
                    raw = {"config_version": 2, "preset": "Medium", "formant": 1.13, "crossover": bad_xo}
                    p.write_text(json.dumps(raw, allow_nan=True))
                    C.CONFIG_PATH = p
                    cfg = C.load()
                    self.assertEqual(cfg["config_version"], 4)
                    self.assertNotIn("crossover", cfg)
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

    def test_sinc_tier_coverage_invariant(self):
        src = (ROOT / "voicechanger_engine.c").read_text(encoding="utf-8")
        m_divs = re.search(r"const double divs\[\d+\]\s*=\s*\{([^}]+)\}", src)
        self.assertIsNotNone(m_divs, "divs[] table not found in voicechanger_engine.c")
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

    def _make_window(self, td: str):
        from n3k0vc import theme
        from n3k0vc.main_window import MainWindow
        old_cfg_dir, old_cfg_path, old_rec_dir = C.CONFIG_DIR, C.CONFIG_PATH, C.RECORD_DIR
        C.CONFIG_DIR = Path(td)
        C.CONFIG_PATH = Path(td) / "config.json"
        C.RECORD_DIR = Path(td) / "recordings"
        theme.ACTIVE_MODE = 0
        win = MainWindow(demo=True)
        win.demo_timer.stop()

        def cleanup():
            win.shutdown()
            win.close()
            C.CONFIG_DIR, C.CONFIG_PATH, C.RECORD_DIR = old_cfg_dir, old_cfg_path, old_rec_dir

        self.addCleanup(cleanup)
        return win

    def test_segmented_real_signal_wiring(self):
        from n3k0vc import theme
        with tempfile.TemporaryDirectory() as td:
            win = self._make_window(td)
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
        with tempfile.TemporaryDirectory() as td:
            win = self._make_window(td)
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
        with tempfile.TemporaryDirectory() as td:
            win = self._make_window(td)
            sample = Path(td) / "sample.wav"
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
        with tempfile.TemporaryDirectory() as td:
            win = self._make_window(td)
            win.demo = False
            with mock.patch.object(audio, "default_device", return_value=C.VIRTUAL_MIC), \
                 mock.patch.object(win.toast, "show_message") as toast_mock:
                win._apply_default_mic(True)
                toast_mock.assert_called_once()
                self.assertIn("already the system default", toast_mock.call_args[0][0])

    def test_windows_cancelled_recording_delayed_unlink_retry(self):
        with tempfile.TemporaryDirectory() as td:
            win = self._make_window(td)
            rec = Path(td) / "cancelled.wav"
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
        with tempfile.TemporaryDirectory() as td:
            win = self._make_window(td)
            win.cfg["mode_profiles"] = {str(C.MODE_MASC): {"preset": ["unhashable"]}}
            win.voice_mode_seg.set_value(C.MODE_MASC, animate=False, emit=True)
            self.assertEqual(theme.ACTIVE_MODE, C.MODE_MASC)
            self.assertEqual(win.cfg["voice_mode"], C.MODE_MASC)
            self.assertAlmostEqual(win.rows["formant"].value(), 0.81, places=2)

    def test_demo_mode_touches_no_audio_devices(self):
        with tempfile.TemporaryDirectory() as td, \
             mock.patch.object(audio, "default_device", side_effect=AssertionError("default_device called in demo")), \
             mock.patch.object(audio, "list_devices", side_effect=AssertionError("list_devices called in demo")), \
             mock.patch.object(audio, "pactl", side_effect=AssertionError("pactl called in demo")):
            win = self._make_window(td)
            self.assertTrue(win.demo)
            self.assertEqual(len(win.sources), 1)

    @unittest.skipIf(C.IS_WIN, "Linux pw-record save-failure label check")
    def test_rec_tick_missing_file_does_not_claim_saved(self):
        class FakeRecProc:
            def poll(self):
                return None

            def send_signal(self, _sig):
                pass

            def wait(self, timeout=None):
                return 0

        with tempfile.TemporaryDirectory() as td:
            win = self._make_window(td)
            win.last_recording = Path(td) / "missing.wav"
            win.rec_proc = FakeRecProc()
            win.rec_left = 0
            with mock.patch.object(win.toast, "show_message") as toast_mock:
                win._rec_tick()
                toast_mock.assert_called_once()
                self.assertIn("Recording failed", toast_mock.call_args[0][0])
            self.assertNotIn("Saved ", win.rec_lbl.text())
            self.assertIn("Recording failed", win.rec_lbl.text())


if __name__ == "__main__":
    unittest.main(verbosity=2)
