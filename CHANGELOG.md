# Changelog

## 6.1.8 (2027-01-02)

Post-audit hardening release fixing all verified findings from the `v6.1.7` external audit plus full CLAP 1.2 64-bit audio buffer (`data64`) support — verified with strict C11 `-Werror`, ASan/UBSan/TSan real-time stress, `cargo clippy --locked --workspace --all-targets -- -D warnings`, **104** Desktop Rust workspace tests, **24** Android Rust unit tests, and Android Kotlin unit tests.

### Android Lifecycle, Calibration & Bridge Reliability (`android/`)
- **Emergency-Bypass Latch Recovery (`bridge/{N3k0AudioBridgeService,CellularCallRedirector}.kt`):** Added `refreshEmergencyBypassState()` before the pre-capture check in `startSession()` so ending an emergency call cleanly clears the bypass latch once `TelecomManager` confirms idle instead of wedging subsequent starts; added `canClearEmergencyLatch()` unit tests.
- **Calibration Apply Baseline Persistence (`mobile_app/{engine,callbacks/shell_stage}.rs`):** Extracted `MobileCtrl::apply_calibration_result()` and cleared `calib_started_relearn` / `calib_phase` before calling `restart_live_preserving_coach()`, preventing `stop_live_inner()` from rolling newly calibrated `f0_est`/`timbre_est`/`h12_est`/`profile_conf` back to `calib_prev_*` during hot-restart.
- **FIFO External Action Queue, Preserved-Bridge Reattach & Handoff Latch (`N3k0PlatformBridge.kt`, `adb/{BootBridgeJobService,AdbBridgeManager}.kt`, `mobile_app/state.rs`):** Replaced the single `pendingExternalAction` slot with a bounded FIFO `ArrayDeque<String>` so rapid Orb/FGS/Tile actions during cold boot or Activity recreation are never lost; guarded `hasPreservedLiveBridgeSession()` and `BootBridgeJobService.onStopJob()` with `hasActiveBridge()` against transient `pingBinder()` blips; always counted down the handoff `CountDownLatch` in `finally` when a dead binder fails `installActiveBridge()`; and isolated `MobileCtrl::new()` host tests from `/data/local/tmp/n3k0`.

### Desktop Audio, Shutdown Wakeups & CLAP 1.2 (`rust/src/`, `plugins/clap/`, `tests/`)
- **Linux Device Enumeration & Wakeup Shutdown (`audio_sys/linux.rs`, `integrations/{task_util,http_api,osc}.rs`):** Treated fresh empty native Linux device snapshots as misses (`None`) so `pactl` fallback stays reachable; retried `UnixWakeWrite::wake()` across `EINTR` and added `wake_and_close()` before `JoinHandle::join()` in HTTP and OSC servers to guarantee `POLLHUP` wakeup.
- **CLAP 1.2 64-Bit Audio (`data64`), Momentary Relearn & ABI Tests (`plugins/clap/n3k0_clap.c`, `tests/suite/clap_abi.rs`):** Advertised `CLAP_AUDIO_PORT_SUPPORTS_64BITS` and added full `data64` processing and zeroing across direct 48 kHz and resampled 22.05–192 kHz paths; made `P_RELEARN` a momentary trigger (`>= 0.5` always fires and reads back `0.0`); and fixed `clap_abi.rs` to check `CLAP_PARAM_IS_READONLY` (`1u32 << 3`) plus added `data64` and repeated-relearn regression coverage.

## 6.1.7 (2027-01-01)

Whole-codebase audit hardening release fixing all verified bugs and UI polish items from the `v6.1.6` 205-file scan across Desktop Rust, IPC, CLAP 1.2, Android (Kotlin + Rust), and Desktop/Mobile Slint UI — verified with strict C11 `-Werror`, ASan/UBSan/TSan real-time stress, `cargo clippy --locked --workspace --all-targets -- -D warnings`, **103** Desktop Rust workspace tests, **24** Android Rust unit tests, and Android Kotlin unit tests.

### Desktop Rust, Audio, IPC & CLAP (`rust/src/`, `crates/`, `plugins/clap/`, `src/`)
- **Stale Stop Generation Guard & Async Save Retry (`app/engine_coord.rs`):** Moved `gen != self.engine_gen` ahead of default-mic state restoration in `WorkerResult::Stopped` so superseded stops never wipe a newly started session's saved predecessor; re-armed `config_dirty = true` on `ConfigSaveResult::Err` so debounced housekeeping automatically retries failed saves; and threshold-gated `profile_conf` persistence with `mark_dirty()`.
- **Audio, Codecs, Config, HTTP & OSC Hardening (`audio_sys/{windows,linux,player,codecs}.rs`, `config.rs`, `integrations/http_api.rs`, `app/integration_hub.rs`, `crates/n3k0-ipc/src/lib.rs`):** Preserved the last valid Windows COM device snapshot on transient forced-enumeration failure; treated empty Linux native device cache hits as misses so `pactl` fallback stays reachable; derived `SamplePlayer::total_dur` solely from decoded PCM length; returned an error on mid-stream Symphonia sample-rate changes instead of silently truncating; range-checked `ModeProfile::from_json` `pitch_mode` on `i64` before casting; gave HTTP `/cmd` body reads a dedicated 2 s deadline; mapped OSC `/n3k0/workspace` booleans to `"0"`/`"1"`; and retried Unix IPC stop wake writes across `EINTR` while closing `wake_wr` before `th.join()` to guarantee `POLLHUP` wakeup.
- **CLAP Parameter Parity & Test Isolation (`plugins/clap/n3k0_clap.c`, `src/n3k0_neural.c`, `tests/`):** Aligned CLAP bounds for `P_FORMANT` (`0.70–1.50`), `P_TARGET_HZ` (`80–400 Hz`), `P_INTONATION` (`0.50–2.00`), and `P_FRIC` (`0.75–1.25`) with `src/n3k0_params.h`; cleared `pending_chunk_ms` defensively in `n3k0_neural_rvc_load_sync`; guarded `c11_rt_and_faiss` against silent skips under `N3K0_REQUIRE_ENGINE=1`; and isolated `layout_stability` and `ui_interactive` from host `~/.config` / `~/.local` using temporary override directories.

### Android Lifecycle, Bridge & Mobile Rust (`android/`)
- **External Action Queueing, Handoff & Bridge Concurrency (`N3k0PlatformBridge.kt`, `AdbBridgeManager.kt`, `BootBridgeJobService.kt`, `N3k0AudioBridgeService.kt`, `N3k0MainActivity.kt`):** Routed `emitExternalAction()` through `queueOrEmitExternalAction()` so Tile/FGS/Orb taps during cold boot or Activity recreation are never dropped; returned an honest error instead of hardcoded `"OK:18:-12.0"` when running self-test during an active live session; opened physical `AudioRecord` capture outside `sessionLock` so failing capture probes cannot stall `stopSession()` or emergency call teardown; burned valid handoff tokens immediately on verification and aborted `installActiveBridge()` if `linkToDeath()` fails on an already-dead binder; skipped `restoreAdbWifiIfToggled()` in `BootBridgeJobService.onStopJob()` while `wirelessSpawning` is active; verified bundled ONNX asset byte lengths during extraction; and scoped ContentVec filename canonicalization strictly to `kind == "onnx"`.
- **Calibration Apply Guard & Goal Clamping (`mobile_app/callbacks/{shell_stage,coach_lab}.rs`):** Preserved calibration error feedback and phase if `restart_live_preserving_coach()` fails on apply, and clamped negative Voice Coach goal indices cleanly to `0`.

### Desktop & Mobile Slint UI Polish (`ui/`)
- **Desktop (`ui/{stage,components/{inputs,glass,domain_cards},dialogs/preset_save}.slint`):** Added `SystemState.is-windows &&` defense-in-depth guard on Stage `VbCableBanner`; restored trigger focus on `StudioCombo` `Escape`; guarded `TooltipState.hide-if` against dismissing owned tooltips; clamped `ModalDialog` dimensions with `max(160px, ...)`; and raised `SavePresetModal` `max-h` to `184px`.
- **Mobile (`ui/mobile/{stage_mobile,modals_mobile,system_mobile,nav_bar}.slint`):** Offset `MobileTouchSlider` step rounding by `root.minimum`; adapted top engine labels and hero orb size below `360–380 px`; made `MobileAppPickerModal`'s `Flickable` stretch cleanly in ultra-short landscape and raised the landscape focus orb floor to `72 px`; added numeric input + accessibility labels to pairing and share-code `TextInput`s; and added `accessible-role: tab-list` on `MobileNavBar`.

## 6.1.6 (2027-01-01)

Post-audit polish release fixing **all verified findings from the v6.1.5 external audit** across Windows VB-Cable live-start & reconnect state transitions, routing shield error-cause precedence, System workspace setup affordance, Desktop player/updater/config/codecs edge cases, Android recreated-state & JNI warning deduplication, C11 `EINTR`-safe `poll()` wakeup, and deterministic CI checks — verified with strict C11 `-Werror`, ASan/UBSan/TSan live-thread + deterministic external-log reentrant teardown stress, `cargo clippy --locked --workspace --all-targets -- -D warnings`, **102** Desktop Rust workspace tests, **24** Android Rust unit tests, and Android Kotlin unit tests.

### Desktop UI, VB-Cable State & Rust Modules (`ui/`, `rust/src/`)
- **VB-Cable Start/Reconnect State & Routing Shield Precedence (`app/{state,engine_coord,optical,modals,integration_hub}.rs`, `ui/{system,main}.slint`):** Cleared stale `vbcable_missing`/`vbcable_output_disabled` flags (and refreshed optical scene/status) on `WorkerResult::Started::Ok` so banners and the routing shield immediately transition to emerald `"Virtual Mic Live"`; propagated VB-Cable flag and status updates on reconnect failures as well as initial starts; preserved detailed `Failed`/`Cancelled` `vbcable_status` outcome messages when `output_disabled`; distinguished VB-Cable-caused vs. unrelated `EngineState::Error` in `compute_route_shield()`; and upgraded the System view disabled-output text to an actionable amber `NoticeBanner` (`"Check setup…"`) matching Stage.
- **Player, Updater, Config, Share & Codecs Hardening (`audio_sys/{player,codecs}.rs`, `integrations/updater.rs`, `config.rs`, `domain/share.rs`):** Reset `SamplePlayer::playing_dry` on natural playback expiry in `is_playing()`; rejected truncated ZIP central-directory trailing bytes (`0 < remaining < 46`) in `extract_zip_entry_checked`; normalized whitespace-only `preset_by_name` inputs and defensive indexing (`list.get(1)`); extracted `wav_max_samples()` with boundary unit tests; and expanded compact-window clamp (`439`/`440`/`441`) and non-finite JSON (`1e999`) regression coverage.

### Android Lifecycle & JNI Observability (`android/rust/src/`)
- **Recreated-State Sync & Deduplicated JNI Warnings (`mobile_app/engine.rs`, `jni_bridge.rs`):** Cleared `RecreatedMobileState.monitor_on` on `finish_start_live_result(Err)` so failed starts cannot resurrect stale `monitor_on = true` on later reattach; factored a per-method deduplicated `with_bridge_named` / `warn_jni_none` helper across all JNI bridge wrappers (including `set_params_batch`, `record_start`, `rvc_load`, and file/clipboard helpers) to eliminate logcat spam while keeping failures observable; and extended calibration-stop regression assertions (`relearn_calls == 0` + full baseline restore).

### C11 Engine & CI Verification (`src/`, `.github/workflows/test.yml`)
- **Signal-Safe Wakeup & Contract Docs (`n3k0_wake.h`, `n3k0_engine_api.h`, `tests/suite/c11_rt_and_faiss.rs`):** Retried Linux `poll()` in `n3k0_wake_wait_ms()` across `EINTR` using remaining `CLOCK_MONOTONIC` deadline with `SIGALRM` interruption tests covering both fallback `nanosleep()` and `eventfd` `poll()`; updated `n3k0_host_stop(h)` header documentation to explicitly cover reentrant calls from log callbacks on any thread.
- **Deterministic CI Checks (`.github/workflows/test.yml`):** Added `|| true` to the `curl` status probe under `set -euo pipefail` so `HTTP 000` / network diagnostics remain reachable before failing; made sanitizer case 5 assert `pthread_equal(stopper_tid, pthread_self())` with a substring match so the external-thread log-callback teardown path is verified deterministically without racing the live thread.

## 6.1.5 (2027-01-01)

Audit-verified polish release fixing **17 confirmed bugs and edge cases** across Windows VB-Cable disabled-output UI state, Desktop config/share/player/updater/codecs, Android start-error & calibration-detach state persistence, C11 wakeup/spectrum safety, and CI verification — verified with strict C11 `-Werror`, ASan/UBSan/TSan live-thread + external-log-callback reentrant teardown stress, `cargo clippy --locked --workspace --all-targets -- -D warnings`, **97** Desktop Rust workspace tests, **22** Android Rust unit tests, and Android Kotlin unit tests.

### Desktop UI, VB-Cable State & Rust Modules (`ui/`, `rust/src/`)
- **Complete VB-Cable Disabled-Output UI & Error Handling (`ui/{state,stage,system,sidebar}.slint`, `app/{state,optical,modals,engine_coord,engine_worker,integration_hub}.rs`):** Added `vbcable-output-disabled` across UI and worker state so an installed VB-Cable with disabled `CABLE Output` renders an amber notice on Stage, System, sidebar badge, and routing shield instead of green `"Virtual mic ready"`, branches properly on start errors without flipping `vbcable_missing = true`, and preserves `vbcable_status` across `Failed`/`Cancelled` setup outcomes.
- **Strict Share-Code Params & Config Hardening (`domain/share.rs`, `config.rs`):** Rejected non-numeric / non-finite present `PRESET_KEYS` values (and non-object `params`) without mutating `AppConfig`; normalized `ModeProfile::from_json` preset strings; looped `parse_param_text` suffix stripping until stable (`"50%%"`); logged `preset_by_name` fallback warnings; preserved compact `window_w` (`>= 440 px`) in `sanitize()` when `compact_mode == true`; and checked `geteuid()`/`metadata("/etc").uid()` in `unix_perm_tests` without mutating `/etc`.
- **Player, Codecs, Updater & Worker Safety (`audio_sys/{player,codecs}.rs`, `integrations/updater.rs`, `app/engine_worker.rs`):** Reset `playing_dry = false` in `SamplePlayer::stop()` and rejected empty PCM slices before playback; guarded `write_wav_16bit_48k_mono` against `> 4 GiB` `u32` overflow; returned `Err` on corrupt ZIP central-directory signatures with `checked_add` offsets in `extract_zip_entry_checked`; and reported `copy_errors: n_files` on failed `CopyRvcFiles` dispatch.

### Android Lifecycle & JNI Observability (`android/rust/src/`)
- **Failed-Start Reset, Calibration Persistence & Dead-Code Cleanup (`mobile_app/engine.rs`, `jni_bridge.rs`):** Reset `monitor_on` and `last_tel` and synced `MobileShell` (preserving `"error"` state) on `finish_start_live_result(Err)`; called `mark_cfg_dirty()` when restoring `calib_prev_*` in both `detach_bridge_for_recreate` and `stop_live_inner`; removed dead `tr.relearn()` lines after `transport.take()` in `stop_live_inner`; and added `#[cfg(target_os = "android")] log::warn!` when JNI bridge invocations fail.

### C11 Engine & CI Verification (`src/`, `.github/workflows/test.yml`)
- **`n3k0_wake.h`, `dsp_math.h` & `n3k0_engine_api.h`:** Retried `nanosleep()` across `EINTR` with `rem` and normalized `timeout_ms < 0` to non-blocking `0` across all wakeup backends; guarded `n3k0_spec_update_band` for degenerate `nb <= 1` (`nb < 2`); documented the single-owner `n3k0_host_stop(h)` and accessor-lifetime contract.
- **CI Hardening (`.github/workflows/test.yml`):** Distinguished HTTP `404` ("not yet published") from network/5xx errors in live release-asset SHA-256 verification and expanded `test-sanitizers` to also stress external-thread log-callback reentrant `n3k0_host_stop()` (`WARN`, `ERROR`, `EXITED`, and external `n3k0_logf`) with failure diagnostics.

## 6.1.4 (2026-12-31)

Targeted post-audit hardening release fixing **8 verified bugs** plus CI verification gaps across the C11 host API, Desktop config/share/VB-Cable/playback paths, Android error-path foreground sync & calibration detach, and GitHub Actions — verified with strict C11 `-Werror`, reentrant-callback ASan/UBSan/TSan stress, `cargo clippy --locked --workspace --all-targets -- -D warnings`, **94** Desktop Rust workspace tests, **21** Android Rust unit tests, and Android Kotlin unit tests.

### C11 Engine & Wakeup (`src/`)
- **Refcounted Deferred C11 Host Teardown (`n3k0_engine_api.c`):** Added atomic `refcount`, `stop_called`, and `cb_lock` startup handoff to `N3k0Host` so reentrant `n3k0_host_stop()` calls from inside live-thread (`WARN`/`ERROR`/`READY`/`EXITED`) or log callbacks safely detach/unwind without freeing `h->sess`, `h->cb_lock`, or `h->cb_inflight` while still in use, and verified all three callback teardown paths under ASan + UBSan + TSan.
- **Unclamped Positive Fallback Timeouts (`n3k0_wake.h`):** Removed the undocumented 10 s cap for positive timeouts in `n3k0_wake_sleep_fallback_ms()` while documenting the short fallback slice for `timeout_ms <= 0` when no `eventfd`/`CreateEvent` handle exists.

### Desktop Rust, Security & Windows/Linux Audio (`rust/src/`)
- **Strict Unix Config Permission Propagation (`config.rs`):** Propagated both `set_permissions(0700)` and `set_permissions(0600)` errors via `?` in `save_config_with_gen()` instead of discarding failures with `let _ =`.
- **VB-Cable Installed vs. Output-Disabled Distinction (`audio_sys/{windows,mod}.rs`, `vbcable/mod.rs`, `app/{modals,engine_coord,engine_worker}.rs`):** Separated raw driver presence (`is_vbcable_installed`) from strict paired engine readiness (`find_vbcable_sink`), so a disabled `CABLE Output` recording endpoint no longer triggers redundant installer downloads or "not installed" UI banners and instead directs users to enable `CABLE Output` in Windows Sound settings.
- **Strict Share-Code Type Validation (`domain/share.rs`):** Rejected present `voice_mode`, `pitch_mode`, and `auto_formant` fields with invalid JSON types or `u64` overflow (`u64::MAX`, floats, strings, `null`) without mutating `AppConfig`, even alongside valid `params`.
- **Linux Fallback Playback Spawn Handling (`audio_sys/player.rs`):** Handled feeder thread spawn failure (and missing stdin) by terminating/reaping the `pw-play`/`paplay` child and returning `Err` instead of silently succeeding.

### Android Lifecycle & CI (`android/`, `.github/workflows/`)
- **Failed Start/Reattach Foreground Sync & Calibration Detach (`engine.rs`, `jni_bridge.rs`):** Synchronized Kotlin `lastLiveState`/`lastLiveIsBridge` and `N3k0ForegroundService` on both `start_live` and `reattach_preserved_bridge` error paths (stopping unattachable remote bridge sessions on failed reattach), and cleared `calib_started_relearn`, restored prior baseline config, and reset the remote estimator (`tr.relearn()`) when detaching mid-calibration.
- **CI Release-Asset Hash Verification & Android Triggers (`test.yml`, `build-android.yml`):** Added conditional published-release SHA-256 verification for AUR, Scoop, and WinGet manifests on post-tag commits in `test.yml`, added the reentrant `n3k0_host_stop()` test to `test-sanitizers`, and added root `Cargo.toml` to `build-android.yml` path filters.

## 6.1.3 (2026-12-30)

Final audit-convergence hardening release fixing **14 verified bugs and edge cases** across Desktop config security, share-code & Windows VB-Cable validation, Linux Test Lab playback, Android Activity recreation & Wireless ADB restore, C11 engine hardening, and CI release parity — verified with strict C11 `-Werror`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, **92** Desktop Rust workspace tests, **19** Android Rust unit tests, and Android Kotlin unit tests.

### Desktop Rust, Security, Audio & CI (`rust/src/`, `.github/workflows/`)
- **Config File & Directory Permissions (`config.rs`):** Enforced owner-only Unix permissions (`0700` on `config_dir` and `0600` on `config.*.tmp` before atomic rename to `config.json`) so persisted local API tokens are never group- or world-readable.
- **Share-Code `i64` Validation (`domain/share.rs`):** Validated `voice_mode` (`0 | 1`) and `pitch_mode` (`0..=2`) as full `i64` values before mutating `AppConfig`, eliminating `i64 as i32` truncation bypasses.
- **Active Voice Coach Backup Reconciliation (`app/modals.rs`):** Reconciled `coach.forced_bypass` and live engine bypass state when importing a `.n3k0profile` backup while a Voice Coach session is active.
- **Windows VB-Cable Output Validation (`audio_sys/windows.rs`, `audio_sys/mod.rs`):** Required an enabled `CABLE Output` recording endpoint for standard VB-Cable (preserving sink-only fallback for third-party drivers) and returned a clear actionable diagnostic when `CABLE Output` is disabled.
- **Linux Test Lab Fallback Playback (`audio_sys/player.rs`):** Streamed already-decoded `f32le` 48 kHz mono PCM from `start_frac` scaled by `gain` directly to `pw-play` / `paplay` stdin on Linux fallback, preserving exact seek offset and audition gain without temp files.
- **OpenGL Shader Error Cleanup (`gpu_renderer/gl_state.rs`):** Deleted intermediate vertex/fragment shader handles on `create_shader` / `create_program` failure paths.
- **CI Release Version Parity (`.github/workflows/build.yml`):** Added release tag vs. `Cargo.toml` version parity guards to both Linux and Windows build jobs (matching Android).

### Android Lifecycle, Detach Cleanup & Wireless ADB (`android/`)
- **Idle/Standalone Rotation State & Bridge Preservation Accuracy (`N3k0MainActivity.kt`, `N3k0PlatformBridge.kt`, `android/rust/`):** Tracked `isActivityRecreatingOnExit` and `lastLiveIsBridge` across the JNI boundary so Focus Mode, teleprompter, and Coach passage survive idle/Standalone rotations; gated bridge preservation on `liveIsBridge` (preventing Standalone sessions with a stale bridge handle from skipping teardown) while honoring `hasActiveBridge` on OS background reclamation too.
- **Clean Detach & Fail-Closed Bridge Start (`engine.rs`, `jni_bridge.rs`, `callbacks/coach_lab.rs`):** Stopped active Test Lab recording, finished active Coach sessions (releasing `coach_forced_bypass` and syncing Kotlin notification state), and cancelled in-progress calibration before detaching a preserved bridge; made `BridgeEngineTransport::start_remote()` stop the remote engine and return `Err` if `attach_shm()` fails; synced Kotlin foreground notification state on Coach `auto_bypass` changes.
- **Retry-Safe Wireless ADB Restore (`AdbBridgeManager.kt`):** Cleared `adbWifiToggledByUs` and `discoveredConnectEndpoint` only after `Settings.Global.putInt("adb_wifi_enabled", 0)` succeeds so transient failures stay armed for retry.

### C11 Engine Hardening (`src/`)
- **Wakeup Fallback Timeout & Defensive Callback Reentrancy (`n3k0_wake.h`, `n3k0_dsp_core.c`, `n3k0_engine_api.c`, `seedvc_engine.h`):** Honored caller `timeout_ms` in `n3k0_wake_wait_ms()` when `eventfd` / `CreateEvent` is unavailable (eliminating 1 ms busy-wait spin), added thread-local reentrancy guards in `n3k0_log_set_cb()` and `n3k0_host_stop()` for direct C-API callers, and updated `heavy_gpu_pub`'s comment to match all 4 GPU sessions.

## 6.1.2 (2026-12-30)

Follow-up audit polish release fixing **12 verified findings** across Desktop Coach/backup sync, Seed-VC v2 mixed-EP priming, Android bridge re-attach & rotation state preservation, Mobile Focus Mode tablet/teleprompter/toast layout, and CI/test coverage — verified with strict C11 `-Werror`, **89** Desktop Rust tests, **17** Android Rust tests (with headless Focus Mode visual verification across `360×780`, `360×515`, `800×360`, and `1024×600`), and Android Kotlin unit tests.

### Desktop & C11 Engine (`src/`, `rust/src/`, `ui/`)
- **Voice Coach & Backup Import Sync (`core.rs`, `modals.rs`):** Persisted `cfg.coach_goal` inside `switch_voice_mode_core` (preventing Coach goal reversion after voice-mode switch + restart) and synchronized `coach.goal_idx`, `coach.auto_bypass`, and `pitch_graph.span_s` immediately on full backup import.
- **Seed-VC v2 Mixed-EP Guard (`seedvc_engine.h`):** Included `ep_reg` in Seed-VC v2's `heavy_gpu` check so GPU-tightened async prime cushions activate only when all 4 ONNX sessions run on GPU.
- **Stage Card Shadow Fidelity (`ui/stage.slint`):** Restricted Stage's lower-deck `clip` to cramped heights (`root.height < 640px && !compact-mode`) so Porcelain Light / Obsidian card drop-shadows stay completely unclipped at normal window sizes (`≥ 680 px`) while still clipping cleanly above the Dock below minimum height.

### Android Bridge Re-Attach, Rotation State & Mobile Focus Mode (`android/`, `ui/mobile/`)
- **Fail-Closed SHM Re-Attach & Retry (`jni_bridge.rs`, `platform_events.rs`):** Extracted shared `attach_shm_fd()` helper so `BridgeEngineTransport::reattach_remote()` returns `Err` (never `Ok` with `shm: None`) when `ashmem` dup/mmap fails, and allowed re-attach retries on subsequent `shm_fd` epoch/tier updates while not live.
- **Seamless Rotation State Preservation (`state.rs`, `mod.rs`, `engine.rs`, `N3k0MainActivity.kt`, `AdbBridgeManager.kt`, `AdbMdnsDiscovery.kt`):** Preserved Focus Mode, teleprompter toggle, Voice Coach passage index, and live `monitor_on` (re-applying `MonEnable` when headphones are connected) across Activity recreation; guarded `isChangingConfigurations` bridge preservation with `hasActiveBridge()` against transient Binder ping hiccups; preserved live API 34+ NSD `ServiceInfoCallback`s across duplicate `onServiceFound` callbacks and cleaned them up on `onServiceLost`.
- **Mobile Focus Mode Tablet, Teleprompter & Toast Polish (`main_mobile.slint`, `modals_mobile.slint`):** Offset Focus Mode toast banners below the `Porcelain`/`Exit` top bar, enabled the 2-column landscape layout on tall tablets/foldables (`width > height`, e.g. `1024×600`), and sized the landscape teleprompter `Flickable` so passage text never collapses.

### CI, Packaging & Test Suite (`.github/workflows/`, `packaging/`, `tests/`)
- Added a fast `test-android` job (`android/rust cargo test --locked --lib` + `./gradlew :app:testDebugUnitTest -x buildRustAndroid`) to `.github/workflows/test.yml`.
- Added explicit `"regex": "$sha256\\s+$basename"` to Scoop's `autoupdate.hash`, generalized `male_speech` fixture caching across parameter tuples in `tests/suite/common.rs`, made `spectral_centroid` assert non-empty inputs `> 0.5 s`, and added regression tests for `attach_shm_fd`, `RecreatedMobileState`, `switch_voice_mode_core` `cfg.coach_goal`, tablet/teleprompter/toast Focus Mode layout, and `changing+finishing` / transient-ping lifecycle cases.

## 6.1.1 (2026-12-30)

Focused audit-verified patch release fixing **17 confirmed findings** across the C11 DSP/neural/audio engine, Android bridge/lifecycle and Mobile Focus Mode UI, and Desktop polish — verified with strict C11 `-Werror`, **90** Desktop Rust workspace tests, **15** Android Rust unit tests (with live headless Focus Mode visual verification across `360×780`, `360×515`, and `800×360`), and Android Kotlin unit tests.

### C11 DSP, Neural Engines & Cross-Platform Audio (`src/`)
- **Dry-Mix Noise Gate Integrity (`n3k0_dsp_core.c`):** Restored noise-gate attenuation on the dry portion of Pure DSP `wet < 1.0` mixes (`gate_aligned`, latency-matched through FlashSR's `np_gate_delay` when active) while preserving raw ungated passthrough for A/B `bypass = 1.0`.
- **Click-Free Monitor Fade-Out & Unified Gain Headroom (`linux_audio.h`, `n3k0_win_audio.c`, `n3k0_android_audio.c`):** Kept Linux (PipeWire/PulseAudio) and Android (AAudio) monitor streams open until the 5 ms `mon_gain_sm` fade-out completes (bounded by a 45 ms deadline), reset `mon_gain_sm = 0.0f` on monitor stream open for clean fade-ins, and unified linear monitor gain caps to `4.0` (`+12 dB`, matching `N3K0_PARAM_MON_GAIN`) across Linux, Windows, and Android.
- **Mixed-EP Prime Cushion, RVC Morph Carrier Reset & Spectrum History (`meanvc2_engine.h`, `seedvc_engine.h`, `rvc_engine.h`, `n3k0_dsp_core.c`):** Required all heavy inference sessions to run on GPU (`all_gpu_pub` / `heavy_gpu_pub`) before tightening async prime margins in MeanVC2 and Seed-VC v2; reset `rvc->morph_carrier = 0` on model load and stream reset; cleared stale `spec_pre_hist`/`spec_post_hist` buffers when entering neural mode or toggling live spectrum analysis on.

### Android Bridge Lifecycle & Mobile Focus Mode UI (`android/`, `ui/mobile/`)
- **Seamless Preserved Bridge Re-Attach & Clean Idle Rotation (`N3k0MainActivity.kt`, `N3k0PlatformBridge.kt`, `android/rust/`):** Implemented `BridgeEngineTransport::reattach_remote()` + `reattach_preserved_bridge()` so recreating the Activity (rotation or OS background reclamation) re-attaches live `ashmem` telemetry, `bypassed`/`muted` state, and controls without interrupting Discord/VoIP audio; tightened `shouldPreserveBridgeOnDestroy()` so idle or Standalone Tier 0 rotations never skip cleanup.
- **Wireless Bridge Spawn, Hot-Swap & Capture Recovery (`AdbBridgeManager.kt`, `AdbMdnsDiscovery.kt`, `N3k0AudioBridgeService.kt`):** Guarded `clearActiveBridge()` with `wirelessSpawning` so killing an orphaned wireless bridge mid-spawn never turns off `adb_wifi_enabled` early, restored `adb_wifi_enabled` when hot-swapping Wireless→Shizuku, drained `captureReopenRequested` via `getAndSet(false)` even when `rec == null`, and registered API 34+ NSD `ServiceInfoCallback` replacements before unregistering the previous callback.
- **Mobile Focus Mode Portrait & Landscape Layout (`ui/mobile/modals_mobile.slint`):** Removed `alignment: space-between` from the outer `VerticalLayout` (which overrode `vertical-stretch: 1` on the center viewport and collapsed Hero Hz, Badges, and Pitch Ribbon in portrait) and sized the landscape Focus Mode orb strictly from `land-mid-h` so the left column clears the floating transport dock cleanly at `800×360` and shorter heights.

### Desktop Polish & Test Suite (`ui/`, `rust/src/`, `tests/`)
- **Desktop Persistence, Sizing & Layout Guards (`ui/main.slint`, `ui/stage.slint`, `rust/src/app/`):** Initialized and persisted Desktop `coach_goal`, `coach_auto_bypass`, and `pitch_window_s` in `AppConfig`; matched `accent-modal-w` to `ModalDialog`'s `root.width - 32px` formula; skipped transient `< 1 px` Stage pitch-monitor resize redraws; elided `"Live pitch monitor"` and clipped Stage's non-GL lower deck above the Dock when forced below minimum height.
- **Regression Tests & Speedups (`tests/suite/`, `android/rust/`, `android/app/src/test/`):** Added dry-mix gate vs A/B bypass DSP test, headless Mobile Focus Mode orientation render test (`360×780`, `360×515`, `800×360`), Kotlin lifecycle/bridge state tests, clamped `spectral_centroid` bounds, and memoized the default `male_speech` fixture via `OnceLock`.

## 6.1.0 (2026-12-29)

Major full-codebase audio quality, visual craft, and Android reliability release resolving **44 verified bugs and acoustic bottlenecks** across the C11 DSP/ONNX neural pipelines, Desktop Rust/GLSL/Slint UI, and Android Kotlin/Rust/Mobile UI — verified by apples-to-apples multi-judge audio benchmarks + ears-on listening, **88/88** workspace tests, Android Gradle + unit tests, and 12 live headless AFTER screenshots.

### Audio Output Quality, C11 DSP & Neural Voice Engines (`src/`)
- **Post-Blend Studio Tone EQ, Dynamics, Auto-Level & Live Spectrum in ALL Neural Modes (`n3k0_dsp_core.c`, `dsp_math.h`):** Moved 4-band Tone EQ (`Chest/Warmth`, `Presence`, `De-Esser`, `Air`), soft compressor, output makeup, and LUFS Auto-Level (with `-32 dBFS` neural speech gate preventing breath pumping) **post-blend & post-FlashSR** so Studio Tone shaping works live across Pure DSP, PC-NSF-HiFiGAN, RVC v2, MeanVC2, and Seed-VC v2 — plus wired live 32-band Pre/Post Bark FFT spectrum telemetry in neural modes and 32-sample sub-block smoothing in `deesser_block`.
- **GCI-Synchronous Open-Phase Breathiness & Cepstral Parity (`source_filter.h`, `cepstral.h`, `denoise.h`):** Fixed 3-block GCI phase lag (`qout = (sf_q_pos - 3) & 3` rewound by `128 * gci_step`) and removed stale `s->voiced` gating in `sf_process` for silky, cycle-locked breathiness; normalized Cepstral random-phase breathiness with `sqrt(0.5 / ola_scale)` (fixing Standard vs Low-Latency −3.01 dB drift) and ported HNR-adaptive harmonic masking & 2D vowel geometry; hardened Bark denoiser initial noise-floor seeding (`hop_rms < 0.008` + `sfm > 0.20` flatness check).
- **Seed-VC v2, MeanVC2, PC-NSF-HiFiGAN, RVC v2 & FlashSR Upgrades (`seedvc_engine.h`, `meanvc2_engine.h`, `pcnsf_engine.h`, `rvc_engine.h`, `neural_polish.h`):**
  - **Seed-VC v2:** Fed 8 tokens (~160 ms) of real left context into `LengthRegulator`'s 1D ConvNet with exact piecewise mel-boundary alignment (halving F0 glitches `0.32% → 0.16%`) and tracked per-session execution providers with consistent CPU fallback.
  - **MeanVC2 + FlashSR:** Fixed DiT GPU warmup sequence length (`L = d_chunk + d_block`) with 2-step KV-cache warmup (`P=0`, `P=d_chunk`), tracked per-session EPs, and forced `deficit = 1.0` in FlashSR for MeanVC2 (`voice_mode == 2`) to unlock `+1.6 dB` cleaner 8–24 kHz studio air.
  - **PC-NSF-HiFiGAN:** Added SwiftF0 chunk-median vocal-fry/octave-drop protection, asymmetric clamped intonation matching `psola.h`, Hann-safe M→F sub-F0 rolloff (`0.50..0.78·f_sh`), and calibrated F→M H1 fundamental support (`+0.09` DNSMOS OVRL on F→M, `+1.8%` P(tgt) on M→F).
  - **RVC v2:** Accounted for `RVC_PAD_RIGHT_MS` in FAISS index retrieval slice bounds, published `latency_samples` atomically on load, and replaced dual-waveform morphing with a hysteresis-latched carrier (`0.48`/`0.52`, zero chorusing, 50% lower CPU).
- **Click-Free Cross-Platform Monitor Ramp & Hardware Audio Fixes (`linux_audio.h`, `n3k0_win_audio.c`, `n3k0_android_audio.c`):** Added consumer-owned 5 ms smooth monitor gain ramping (`mon_gain_sm`) on Linux, Windows, and Android; tightened Windows AEC3 idle flush threshold (`6 → 2`); reset `g_last_cap_sr` on Android open and mapped `echo_cancel` to `AAUDIO_INPUT_PRESET_VOICE_COMMUNICATION`.

### Desktop Visuals, Shaders, Charts & State Sync (`ui/`, `rust/src/`)
- **Fixed Compact Mode (`440×680`) Missing Bottom Dock (`ui/main.slint`, `rust/src/app/{headless,integration_hub,mod,optical}.rs`):** Added `min-height: 0px; preferred-height: 0px;` on the Workspace/Viewport host and collapsed hidden workspace heights to `0px` so the live Mic/Out Dock stays visible at `440×680` across Obsidian, Porcelain, and HC themes; unified Compact width to `440 px`.
- **Charts, Shaders & Native Accent Picker (`rust/src/gpu_renderer/shaders/`, `rust/src/charts/`, `ui/dialogs/accent_picker.slint`, `rust/src/theme.rs`):** Eliminated the right-edge Pitch Ribbon stub past the comet beacon (`xMask` inside `[padX, 1 - padX]`); rendered Pitch Monitor `"typical male"`/`"typical female"` scrim pills on top of live waveforms; replaced bitmap-baked HSV picker markers with exact 0 px native Slint overlays; gated High-Contrast astrolabe clutter & orbital motion behind `!isHc` and fixed HC bezel arc colors; raised `sky_aspect` cap (`10 → 28`); enforced ≥ 4.6:1 contrast against `p.well` on both `accent_hi` and `accent2_hi` for extreme custom hexes (`#000000`/`#ffffff`/`#facc15`); fixed HC-Light `focus-ring`, bright CTA hover/press darkening, Coach `"Auto A/B bypass"` alignment, Signal Chain `"AEC"` width & live neural `"EQ + Dyn"` status, Mini-HUD keyboard focus, and Test Lab drop-zone clipping.
- **State Sync & Safety (`rust/src/domain/telemetry.rs`, `rust/src/app/{engine_coord,persona,test_lab,callbacks}.rs`):** Added `!is_finite()` telemetry guards in `effective_output_f0`, reset dock caches on every start/stop/reconnect, added `was_enabled` cleanup & `OPTICAL_SCENE` dirtying on neural toggles/presets, ensured audition WAV directory creation in Test Lab, and fixed Demo Wizard calibration auto-launch.

### Android Full-Stack Reliability & Mobile Visuals (`android/`, `ui/mobile/`)
- **Zero-Root Bridge Survival & Binder Responsiveness (`AdbBridgeManager.kt`, `BootBridgeJobService.kt`, `AdbMdnsDiscovery.kt`):** Deferred `adb_wifi_enabled = 0` restoration until bridge disconnect/failure (preventing Android 11–16 `adbd` from SIGKILLing freshly spawned `BridgeMain` on reboot/silent reconnect), moved blocking `shmFd` & model FD IPC outside `@Synchronized`, and deduplicated API 34+ mDNS `ServiceInfoCallback`s by `serviceName`.
- **Cellular Call Mode Safety & Anti-Aliased Uplink (`CellularCallRedirector.kt`, `N3k0AudioBridgeService.kt`):** Added a fail-closed 400 ms two-stage Telecom emergency verification window (`t+200 ms`, `t+400 ms`) before engaging `MODE_CALL_REDIRECT`, added a 4th-order Butterworth anti-aliasing LPF (`fc = 6800 Hz`) prior to 48→16 kHz cellular decimation, added API 29–30 Bluetooth SCO detection, and triggered immediate capture reopen on USB/wired mic hot-plug.
- **Android 12–16 Lifecycle, Insets & Thermal Safety (`N3k0MainActivity.kt`, `N3k0PlatformBridge.kt`, `N3k0QuickTileService.kt`, `FloatingOrbService.kt`, `android/rust/`):** Moved GLES pause from `onResume`/`onPause` to `onStart`/`onStop` (fixing dialogs & Split-Screen blanking); preserved active UID 2000 bridge calls across Activity rotation & background reclamation (`detach_without_stopping`); kept FGS alive across hot-restarts (`keep_fgs`) and launched foreground Activity from Quick Tile / Floating Orb on API 31+ before starting FGS; cached & replayed startup thermal & capture-silenced state; merged `currentWindowMetrics` insets on API 30+ and avoided double IME padding on API 29 `adjustResize`; gated RVC loads on `!thermal_stepped_down` with cool-down auto-resume; wired Standalone `echo_cancel`; persisted Coach goal/auto-bypass & Pitch Window in `AppConfig`.
- **Mobile Slint Polish (`ui/mobile/`):** Removed the transparent bottom gap below `MobileNavBar` on gesture-nav phones, reworked Focus Mode landscape into a 2-column layout with zero nested `Flickable`s and exact exported `focus-ribbon-w/h`, added IME auto-scroll on pairing & share-code inputs, raised Floating Mini-Orb menu touch height to ≥ 40 dp with live width re-clamping & short-edges cutout mode, and eliminated 360dp portrait overflow across Stage, Persona, Coach, System, and App Picker.

## 6.0.1 (2026-12-29)

Comprehensive full-codebase and visual polish maintenance release resolving **all 47 P0–P3 findings** across Desktop Slint/GLSL/charts, Android Mobile UI/Kotlin/Rust, C11/ONNX/CLAP audio engine, Desktop state sync, and packaging manifests — verified against 84 automated tests, Android Gradle build, and live headless visual inspection across all themes and minimum window sizes.

### Visual Craft, Shaders, Charts & WCAG AAA High-Contrast (`ui/`, `rust/src/{charts,software_canvas,theme}.rs`, `rust/src/gpu_renderer/`)
- **Live Pitch Monitor & Accent Picker Clarity (`charts/{pitch,hsv,eq,vowel}.rs`):** Added vertical Y-axis label collision culling at minimum `1120×680` height, smart side-by-side target drag pill placement alongside the backend badge, dark scrims behind `typical female`/`typical male` band labels, inset HSV SV picker reticle so bright colors (`v ≈ 1.0`) never clip the ring, dark `#000000` EQ node rings in High-Contrast Light, and dynamic prompt fitting on narrow mobile vowel canvases.
- **High-Contrast Pitch Ribbon & Shader Fidelity (`software_canvas.rs`, `pitch_ribbon.frag`, `vocal_core.frag`):** Unified High-Contrast Dark/Light Pitch Ribbon Input/Output trace colors with the Live Pitch Monitor, added aspect-corrected `u_aspect` circular comet beacons with right-edge clearance, and made `vocal_core.frag` idle tint light/dark-aware so Porcelain Light orbs stay warm instead of slate-blue.
- **Coach Vocal Sky & Desktop Layouts (`ui/{coach,main,titlebar,stage,studio,test_lab,persona,sidebar,system}.slint`, `ui/components/{controls,inputs,domain_cards}.slint`, `ui/dialogs/preset_share.slint`):** Lowered Vocal Sky FBO height clamp (`120 → 72 px`) across Slint/Rust/OpenGL to eliminate vertical squashing and corner clipping, relocated live session chips to bottom-right so the Champagne Gold PB star shines uncovered, prevented `680 px` clipping in Coach & dual-banner Stage, delayed `route-shield-label` expansion to `>= 1300 px` to eliminate `1180 px` TitleBar squeeze, balanced multi-column grids (`min-width: 0px; preferred-width: 0px`), fixed Pure OLED sidebar dot cutout rim, swatch-local `SurfaceSwatchCard` preview dots, bright custom-accent `ToggleSwitch` thumb contrast (`accent_text = on_acc`), HC-Light slider thumb contrast, icon-only `StudioButton` centering + label eliding, Simple Mode / Pitch-Off spacing leaks, Compact Hero Card alignment, and literal backticks in Share Preset copy.

### Android Mobile UI, Floating Mini-Orb & Runtime (`ui/mobile/`, `android/rust/`, `FloatingOrbService.kt`)
- **Zero-Overflow 360dp & Landscape Mobile Layouts (`stage_mobile.slint`, `modals_mobile.slint`, `system_mobile.slint`):** Fixed Mobile Stage Hero Card right-edge overflow on 360dp phones, wrapped `MobileFocusOverlay` and `MobileCalibrationModal` in scrollable `Flickable` containers with responsive landscape/360dp sizing, fixed `MobileRoutingWizardModal` close-button clipping & IME landscape floor, added `min-width/preferred-width: 0px` on stretched tiles/gauges, fixed HC-Light slider thumb contrast, normalized lowercase custom-accent hex, and removed Subtab 1 spacing leak.
- **Mobile Shaders, Telemetry & Floating Orb (`optical_charts.rs`, `telemetry.rs`, `shell_stage.rs`, `FloatingOrbService.kt`):** Wired live `orb_center` and `ribbon_aspect` updates into Mobile GLES 3.0 shaders, matched software Vocal Sky canvas dimensions to actual container size, honored Mute in mobile pitch/vowel telemetry, eliminated JNI/notification spam during formant touch drags, wrapped the Floating Mini-Orb expanded pill in a viewport-clamped `HorizontalScrollView` with dp-sized text + landscape horizontal display-cutout insets, and fixed standby ring color updates on Fem↔Masc toggle.

### C11 Audio, ONNX Fallback, CLAP 1.2 & Desktop State Sync (`src/`, `plugins/clap/`, `rust/src/app/`, `rust/src/config.rs`, `packaging/`)
- **C11 Neural Warmup & Audio Polish:** Added GPU→CPU warmup `Run()` fallback in `pcnsf_engine.h`, `meanvc2_engine.h`, and `seedvc_engine.h`; freed all 14 leaked `OrtStatus*` error-path objects; updated `r->asrc_prev` after Tier-2 backlog drops in `rt_ring.h` to prevent 1-sample splice spikes; smoothed neural de-esser bypass & bus transitions in `n3k0_dsp_core.c`; fixed offline `--np-pipe` mid-file `--set-at neural_polish=1` loading; corrected `CLAP_SINC_DELAY` (`7.5 → 8.0`), shrank unused 16 KB `SFStage::ola`/`nola` upper half, removed dead `PeakLimiter::gr_db`, and added unconditional `<pthread.h>` include in `pcnsf_engine.h`.
- **Desktop State Sync, Perf & Packaging:** Enforced neural exclusivity after Undo/Redo (`AppConfig::enforce_neural_exclusivity`), delegated `StudioController::effective_output_f0` and `optical::f0_to_norm` to shared `domain::telemetry` SSOT, fully reset `last_tel` on engine restart & hotplug reconnect, preserved live PC-NSF status on `refresh_rvc_models()` and reset load state on backup import, quantized `seedvc_chunk_ms` in `config::sanitize`, eliminated 60 Hz string formatting churn, added CI packaging manifest verification, and synced AUR/Scoop/WinGet manifests to `6.0.1`.

## 6.0.0 (2026-12-27)

Major acoustic & neural voice-conversion breakthrough introducing **three pure-C11/ONNX neural voice engines** (*PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural*, *MeanVC2 Zero-Shot Streaming*, and *Seed-VC v2 Ultra-Natural BigVGAN v2*), **−21.3 ms** combined live latency reduction on GTCRN + FlashSR, `auto_cep` continuous soft-voicing naturalness upgrades, a unified 3-tab Persona Studio with 1-click SHA-256 verified downloaders & 6 s Self-Voice capture, and **four complete adversarial audit-fix-listen convergence rounds** across C11, Rust, Slint UI, Security, Performance, and Android.

### Pure-C11 Neural Voice Engines — Zero Python, Zero Pitch-Shifter Artifacts (`src/{pcnsf,meanvc2,seedvc}_engine.h`, `src/n3k0_neural.{h,c}`)
- **PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural (`src/pcnsf_engine.h`):** Replaces TD-PSOLA with OpenVPI's 44.1 kHz neural source-filter vocoder driven by bundled `SwiftF0` (exact 0 ms frame alignment + 1-frame spike rejection + 3-frame median F0 + 3-tap `vprob` smoothing), C1-continuous Fant magnitude warping with HF taper >5.5 kHz, smooth LF spectral tilt, gentle sub-F0 chest-leak trimming on upward shifts, and zero-latency `PCNSF_EDGE_PAD = 2` replicated Mel/F0 frames (`L=8, R=2`, LL 4-frame `87.4 ms` / Std 6-frame `110.6 ms`, **RTF 0.22–0.30** pure CPU, **UTMOS 3.09–3.70**, **P808 4.05–4.07**).
- **MeanVC2 Zero-Shot Streaming (`src/meanvc2_engine.h`):** Native C11/ONNX streaming zero-shot voice cloning from any 3–8 s WAV reference clip with instant zero-cost dual-reference **Ref A ↔ B morphing**, 120 ms Quality & 40 ms Low-Latency presets (`v_right = 4`, `MVC_KV_CAP = 96`, partial-range `mvc_vocos_istft`, reusable DiT `OrtValue`s, atomic `loaded_preset_pub`, clean silence upsampler flush), and seamless **FlashSR 48 kHz Air** post-polishing (**UTMOS 3.15–3.80**, **P(tgt) 0.982–0.992**, **P808 4.09–4.26**, real-time pure CPU).
- **Seed-VC v2 Ultra-Natural Zero-Shot Streaming (`src/seedvc_engine.h`):** Native C11/ONNX streaming BigVGAN v2 22.05 kHz + DiT cosine-scheduled Euler flow-matching Mel-Inpainting over a 1.6 s rolling ASTRAL context (`ref = 2.5 s`, `R = 8`, `var = 2e-4`, `sil_chunks >= 2`, reusable `OrtValue`s) + optional FlashSR 48 kHz Air — delivering human-indistinguishable voice conversion preserving natural sighs, breath, and accent (**UTMOS 3.31–3.66**, **P(tgt) 0.975–0.997**, **P808 4.00–4.15**).
- **Lazy Neural Allocation & Parallel Live Startup Overlap (`src/n3k0_neural.c`, `src/n3k0_session.c`, `rust/src/app/engine_worker.rs`):** Heavy neural engines allocate lazily on first load (0 extra MB for Pure DSP) and overlap async ONNX session loading with live audio-stream startup (`InitialNeuralModels`) with torn-free startup reconciliation.

### Latency Reductions, DSP Quality & Audio I/O Reliability (`src/{gtcrn_denoise,neural_polish,cepstral,psola,linux_audio}.h`, `src/n3k0_{dsp_core,win_audio}.c`)
- **−21.33 ms Combined Live Latency Reduction (1-Block Pipelined Harvest):** Tightened both `GTCRN` (`GT_LAT_PIPE = 2072 → 1560`, **32.50 ms**) and `FlashSR` (`NP_LAT_PIPE = 1932 → 1420`, **29.58 ms**) from 3-block to exact 1-block (`+5.33 ms`) live worker harvests with doubled circular resampler rings and constant-power HF deficit blending (`sqrt(deficit)`).
- **Pure-DSP Exit Preroll & Cepstral Naturalness:** Moved neural-exit OLA preroll arming ahead of `ps_run_ex` (`n3k0_dsp_core.c`) and held PSOLA synthesis cursor `-512` samples during `skip_synth` (`psola.h`) for zero-gap neural→Pure-DSP transitions; enabled `auto_cep = true` by default with continuous soft-voicing weight `v_w` in `cepstral.h`; enforced strict neural priority (`seedvc > meanvc > rvc > pcnsf`) for FlashSR loading.
- **Cross-Platform Live Audio Parity:** Respected `low_latency` `out_target` in PipeWire (`linux_audio.h` `qmin = qmax + 128`) and added matching dynamic WASAPI capture/playback quantum tracking (`cap_quantum` / `out_quantum`) in `n3k0_win_audio.c` to prevent splice drops on 20 ms USB/Bluetooth mics.

### 3-Tab Persona Studio, Security, App Performance & 4-Round Convergence Audit (`ui/`, `rust/src/`, `crates/`, `android/`, `tests/`)
- **Unified Studio & Persona UX (`ui/{studio,persona,main}.slint`, `rust/src/app/{persona,engine_coord,ui_sync}.rs`):** Added a 3-tab Persona engine switcher (*RVC v2* · *MeanVC2* · *Seed-VC v2*), 1-click SHA-256 verified ONNX/ZIP downloaders, 6 s Self-Voice reference capture, Studio PC-NSF toggle + Compute EP selector, zero-spacing right-column tab layout, and `n3k0vc-ctl pcnsf` / OSC `/n3k0/pcnsf` / OBS `/overlay` / Test Lab offline audition parity.
- **Security Hardening (`rust/src/integrations/updater.rs`, `rust/src/vbcable/zip.rs`, `rust/src/config.rs`, `rust/src/audio_sys/codecs.rs`, `N3k0PlatformBridge.kt`):** Pinned `SEEDVC2_DOWNLOADS` to commit SHA `dc7f5b75ad555dfa5a9428e62f995bbef926aa08`; enforced mandatory SHA-256 verification on cached PC-NSF models; added `create_new(true)` unique `.part` paths, ZIP64 entry-count & LFH-vs-CD consistency & data-vs-CD bounds checks; sanitized `persona_profiles[*].rvc_index_path`; guarded leading-`-` relative paths in `ffmpeg` fallback; and guarded `Content-Encoding` length checks on Android.
- **Idle & Live App Performance (Desktop & Android):** Wrapped `GpuSharedState.scene` in `Arc`, eliminated idle/skipped-frame/SW-fallback scene clones on both Desktop (`optical.rs`) and Android (`optical_charts.rs`), added ~12 Hz idle Vocal Sky & ~25 Hz software canvas throttling on both platforms, cached 60 Hz dock/subtitle/pill/weight/vowel Slint updates, and fixed Android thermal step-down chart/satellite parity + RVC unload on FlashSR/error disarm.
- **Verification:** Passed all **86/86** desktop workspace tests (including multi-DPR `1120×680` Persona 3-tab stability & zero-gap 1-block GTCRN/FlashSR tests), Android Rust check, CLAP 1.2 ABI lifecycle, UI screenshot verification, and direct audio listening sign-off with **0 warnings**.

## 5.2.0 (2026-12-27)

Cross-platform expansion introducing the full native **Android 10–16 Studio (`arm64-v8a` single APK)** with zero-root Discord/app virtual mic routing and Experimental Cellular Call Mode, alongside a three-loop full-codebase QC, shared domain SSOT architecture, and tactile Optical Kinetic UI elevation across Desktop, Android, C11 DSP/ONNX, and CLAP 1.2.

### Native Android Studio — Zero-Root Virtual Mic, Cellular Call Mode & 16 KB S25 Ultra Readiness (`android/`, `src/n3k0_android_{audio,bridge_jni}.c`, `ui/mobile/`)
- **Complete Slint 1.19 + Skia GLES 3.0 Mobile Studio (`android/rust/`, `ui/mobile/`):** Shipped all five mobile workspaces (*Stage*, *Studio*, *Persona*, *Coach*, and *System* with sticky *Routing / Test Lab / Appearance* subtabs), Acoustic Aquarium Focus Mode with scrollable Coach teleprompter, 3-layer GLES 3.0 Vocal Core / Pitch Ribbon / Vocal Sky shaders, 0 Hz idle Skia chart rasterization, and 100% `.n3k0profile` & `n3k0://` Desktop config compatibility.
- **Single Full `arm64-v8a` APK with Strict 16 KB ELF Page Alignment (`android/app/build.gradle.kts`, `android/app/proguard-rules.pro`):** Bundles ONNX Runtime (`QNN`/`NNAPI`/`XNNPACK`) and `flashsr.onnx`, `gtcrn_simple.onnx`, and `swiftf0.onnx`, verified at `0x4000` ELF `PT_LOAD` alignment and `zipalign -P 16` across all 5 `.so` libraries for Samsung Galaxy S25 Ultra (Android 15/16, One UI 7/8) with R8-safe keep rules and zero `libc++_shared.so`.
- **3-Tier Zero-Root Virtual Mic Routing (`android/app/.../{adb,bridge}/`):** Instant Tier 0 Standalone `AAudio` headphone monitor, Tier 1 built-in Wireless Debugging ADB bridge (native SPAKE2 + TLS 1.3 + mDNS 30s pairing, AndroidKeyStore key persistence, silent Wi-Fi boot auto-reconnect), and Tier 2 automatic Shizuku detection — powering a `UID 2000` `AudioPolicy` virtual microphone with per-app Smart Scope (Discord, Telegram, WhatsApp, games) or Global All-Apps mode, Floating Vocal Prism Mini-Orb, and Quick Settings Tile.
- **Experimental Cellular Call Mode with Unconditional Fail-Closed Emergency Bypass (`CellularCallRedirector.kt`, `EmergencyCallGuard.kt`):** Rootless `MODE_CALL_REDIRECT` over `UID 2000` with hardware Audio HAL probe, per-call stall fault latch, and fail-closed emergency bypass (immediately disengaging on `911`/`112`/`999`/`000`+ or whenever `TelecomManager.isInEmergencyCall()` returns `true` or `null`).
- **Android 14–16 Lifecycle & Audio Hardening (`N3k0MainActivity.kt`, `N3k0ForegroundService.kt`, `src/n3k0_android_audio.c`):** Registered `PRIORITY_OVERLAY` `OnBackInvokedCallback` to prevent Slint's default Back handler from killing live Discord audio; moved `OnApplyWindowInsetsListener` to `android.R.id.content` for reliable IME/rotation avoidance; deferred Floating Orb / Quick Tile standalone launches until `onResume()` to satisfy Android 14–16 `FOREGROUND_SERVICE_TYPE_MICROPHONE`; fixed A2DP resampled monitor full-callback `RtRing` target sizing (`aa_mon_data_cb`/`aa_rs_pull_ring`); and enforced generation-ordered async config saves + RVC Pure-DSP gating.

### Shared Domain SSOT, Tactile UI Elevation & WCAG AAA High-Contrast Perfection (`rust/src/domain/`, `rust/src/{charts,software_canvas,gpu_renderer}/`, `ui/`)
- **Shared Cross-Platform Domain Crate Module (`rust/src/domain/`):** Consolidated `RvcState`, ContentVec filename/path discovery, effective output F0, pitch-ribbon resampling, `n3k0://` share-code validation with cross-mode fallback, Voice Coach Vocal Sky star projection (dark/light/HC aware), and runtime engine parameter building into a single Slint-free SSOT shared by Desktop and Android.
- **Tactile UI Craft & Zero GPU Texture Clipping (`ui/`, `rust/src/charts/`, `rust/src/gpu_renderer/shaders/`):** Added a global TitleBar Power Pill, unified split Monitor pill & symmetric Route Shield, Compact Mode Stop/Go Live button, hoisted System Appearance live preview above scroll (zero `clip: true` ancestors on `BorrowedOpenGLTexture`), fixed `SegmentedControl` pill/label alignment across all widths, elevated Coach Trophy KPI hierarchy, bounded Focus Mode & modal dialogs, and sealed WCAG AAA High Contrast Dark & Light across every Slint widget, EQ/FFT/Pitch/Vowel/Waveform chart, Dock Output Meter, software canvas, and GLSL fragment shader.

### C11 Engine, Desktop Rust, IPC/CLI/HTTP/OSC & Three-Loop QC Verification (`src/`, `rust/src/`, `crates/`, `tests/`, `.github/workflows/`)
- **C11 DSP, ONNX/RVC & Audio Reliability:** Eliminated ~+9 dB click on compressor toggle in `n3k0_dsp_core.c`; enforced canonical `state_lock -> ctrl_lock` lock ordering, `ctrl_gen` cancellation, and smooth fade-out before RVC voice hot-swap in `rvc_engine.h`; prevented Pure DSP offline processing from loading RVC models when `rvc_enable == 0`; fixed GTCRN warmup flag clearing, PipeWire `qmax` clamping, and Linux sample-player error cleanup.
- **Desktop Security, IPC, Shutdown & CI Hardening:** Hardened `ControlCommand::from_str` strict arity & multi-space preset parsing in `n3k0-ipc`/`n3k0vc-ctl`; returned live `StatusSnapshot` JSON on HTTP `POST /cmd` `"status"`; serialized Persona `.onnx` copy worker and joined offline Test Lab DSP/ONNX workers cleanly on shutdown; expanded `HOST_LOCAL_STRIP_KEYS` (`mon_enable`, `rvc_enable`, `rvc_ep`, `app_profiles`); added Windows Named Pipe support in live IPC integration tests; and added Android `arm64-v8a` APK release packaging with 16 KB ELF verification & tag-vs-manifest version guards to `.github/workflows/build.yml`.

## 5.1.0 (2026-12-26)

Comprehensive architecture overhaul and four-round full-codebase + live GPU visual polish release across the C11 audio/neural engine, CLAP 1.2 plugin, Rust studio controller, OpenGL shader pipeline, Slint UI, and automated verification suite.

### C11 Engine, `n3k0-engine-sys`, CLAP 1.2 & Sanitizer CI (`crates/n3k0-engine-sys/`, `src/`, `plugins/clap/`, `CMakeLists.txt`, `.github/workflows/test.yml`)
- **Isolated `n3k0-engine-sys` FFI Crate & Thin LTO (`crates/n3k0-engine-sys/`, `Cargo.toml`):** Extracted C11 static library compilation into a dedicated workspace sys-crate so UI/Rust edits no longer recompile the C engine, and enabled `lto = "thin"` for faster, tighter release builds while preserving zero `glib` dependencies in `Cargo.lock`.
- **CLAP 1.2 Full 16-Parameter & Keyed v2 State Serialization (`plugins/clap/n3k0_clap.c`):** Exposed all 16 Pure-DSP parameters with exact ranges, defaults, display formatting (`%.2fx` fricatives), and bounds-clamped normalized mapping, backed by forward-compatible keyed v2 state serialization with seamless v1 backward-compatible loading.
- **FAISS `IndexIVFFlat` Coarse Voronoi Probing, Strict Neural Tensor Guards & Audio Reliability (`src/`):** Upgraded native RVC FAISS `.index` loading to true coarse-quantizer Voronoi cell probing; added shared `n3k0_wake.h` wake primitives, unified `Biquad` DSP math in `dsp_math.h`, explicit `sync_out` on `RvcEngine`, strict ContentVec/RVC primary & secondary voice2 + GTCRN runtime tensor validation, Windows WASAPI `low_latency` buffer sizing (`in_target_samples`/`in_high_samples`) + telemetry fallback, Linux PipeWire monitor unplug/replug recovery & safe shutdown ordering (`mon_ev_fd` closed after PipeWire loop teardown), even-clamped 4 GiB WAV RIFF finalization with accurate logging, and `N3K0_REQUIRE_AEC` CMake enforcement.
- **Dedicated Sanitizer CI Job (`.github/workflows/test.yml`):** Added a Linux `test-sanitizers` CI workflow running Clang/GCC ASAN+UBSAN+LSAN and TSAN stress harnesses across lock-free `rt_ring.h`, pure-DSP seqlocks, and mid-stream scheduled offline engine runs.

### Unified Token SSOT, Modular OpenGL Pipeline, Charts & Slint UI (`tokens.toml`, `build.rs`, `rust/src/{gpu_renderer,charts,software_canvas,motion}.rs`, `ui/`)
- **Single-Source-of-Truth Design Tokens (`tokens.toml`, `build.rs`, `rust/src/theme.rs`, `ui/theme.slint`):** Consolidated surface, accent, status, typography, and WCAG contrast tokens into `tokens.toml` with build-time Rust + Slint codegen, added explicit `Theme.focus-ring`, unified `motion::resolve_spectrum_rgb`, and darkened `ember.c_light` (`#9a3412`) for ≥ 4.5:1 WCAG AA compliance.
- **Modular OpenGL 3.3 / ES 3.0 Pipeline & External Shaders (`rust/src/gpu_renderer/`):** Split `gpu_renderer.rs` into focused Rust modules + 6 external `shaders/*.{vert,frag}` files, added deferred FBO texture cleanup (`retired_targets`), smooth FBO edge fading, `safeAtan()` GLES NaN protection, cyclic 3-segment bezel gradients, dynamic sky corner rounding, Y-axis parallax parity, Porcelain Light & HC-Light calibration/gold/frost/muted contrast parity across both GPU shaders and `software_canvas.rs`, and AA radar sweep + Champagne Gold PB halo in Vocal Sky.
- **Modular HiDPI Charts & Slint Component Kit (`rust/src/charts/`, `ui/components/`, `ui/dialogs/`):** Decomposed charts and Slint widgets/modals into modular files; wired all 21 `Card`s to `Theme.compact-density`; unified `1.5px Theme.focus-ring` and `TextInput` selection styling; tightened WCAG AAA High-Contrast borders across titlebar, rail, cards, badges, toggles, and Command Palette; added responsive 26 px resonance-bar fitting and `1120×680` Coach/Stage layout polish; and pruned unused Slint properties and dead internal exports.

### Reactive Controller Commit, Typed Domain Globals & Config SSOT (`rust/src/app/`, `rust/src/{config,audio_sys,integrations}/`, `ui/state.slint`)
- **Explicit `DirtyFlags::commit()`, Single-Shot Housekeeping & Clustered State (`rust/src/app/`):** Replaced scattered UI sync calls with explicit `DirtyFlags(u64)` + `commit()` + `run_ctrl(EditPolicy)`, swapped periodic housekeeping checks for a single-shot deadline `hk_timer` (preserving strict 0 Hz idle), moved all 145 Slint callbacks onto 9 typed domain globals, unified `CancellableTask` with RAII `FinishGuard` and `UnixWakeRead`/`UnixWakeWrite`, shared `TrayMenuSpec` across Linux/Windows trays, and unified `DeviceFlow` + `ParsedGraph` PipeWire analysis.
- **Config Macro SSOT, Generation-Tagged Saves & Edge-Case Hardening (`rust/src/config.rs`, `rust/src/app/`):** Built a 27-slider macro table + `HostLocalConfig` SSOT, generation-tagged async `WorkerResult::ConfigSaveResult` with `O_EXCL` atomic tempfiles and `save_retry_on_force`, strict active-modal & DSP-key guards, Test Lab playback finish synchronization, hotplug reconnect 60 Hz tick handling, stopped-engine undo RVC validation, and `apply_imported_preset_payload` bounds validation.

### Expanded Regression Suite & Four-Round Scan-and-Fix Convergence (`tests/`)
- **74 Active Workspace Tests:** Added `naga` offline GLSL AST/IR + uniform binding verification (`tests/suite/shader_validation.rs`), exhaustive C11 `rt_ring.h` & 22-case FAISS/NumPy parser + IVF Voronoi tests (`tests/suite/c11_rt_and_faiss.rs`), a 900-color HSV WCAG AA sweep, `tokens.toml` SSOT sync test, `motion.rs` 200k-frame phase/spring/idle-freeze tests, and Section 7 v5.0+ interactive UI tests (`tests/ui_interactive.rs`), followed by four full codebase and AMD dGPU visual audit-and-fix convergence rounds.

## 5.0.0 (2026-12-26)

Major visual & interaction redesign — **Vocal Prism · Optical Kinetic Studio** — introducing a 3-layer hardware-accelerated OpenGL 3.3 / ES 3.0 optical canvas (with zero-compromise `tiny-skia` software fallback), deterministic spring motion physics, orthogonal Surface × 7 Energy Spectra × WCAG AAA themes, Acoustic Aquarium Focus Mode, Voice Coach 1:1 Vocal Sky Observatory, `Ctrl+K` Spotlight Command Palette, redesigned Vocal Prism icon, and six full-codebase audit-and-fix convergence passes.

### Vocal Prism — 3-Layer GPU Optical Engine & Deterministic Motion (`rust/src/{gpu_renderer,motion,software_canvas}.rs`, `rust/src/app/optical.rs`, `tokens.toml`)
- **Three-Layer OpenGL 3.3 / ES 3.0 Shader Pipeline (`rust/src/gpu_renderer.rs`):** Built a zero-copy Slint `BorrowedOpenGLTexture` pipeline featuring:
  - **Layer 1 Acoustic Atmosphere (`ATMOSPHERE_FS`):** Slow flowing optical caustics reacting to live voice energy, Feminine ↔ Masculine liquid color morphing, A/B bypass crystalline frost, and crimson audio-alert glow — framed cleanly under custom glass chrome.
  - **Layer 2 Raymarched Vocal Core & Live Pitch Ribbon (`VOCAL_CORE_FS`, `PITCH_RIBBON_FS`):** A 3D blown-glass volumetric gyroid vocal plasma orb with a 60-tick graduated bezel, tethered orbiting DSP pipeline satellites (`HNM-PSOLA`, `GTCRN`, `FlashSR`, `AEC`, `RVC`), a live dual-trace glowing Pitch Ribbon, and an automatic `tiny-skia` software renderer fallback whenever OpenGL 3.3 / ES 3.0 is unavailable.
  - **Layer 3 Transient Optical Celebrations (`OVERLAY_FS`):** Short-lived (≤1.2 s) click-through refraction portals, 4-point diffraction star comets, Champagne Gold Personal Best & 10s-streak shockwaves, and magnetic drag-and-drop fields.
- **Deterministic Spring Physics & Zero-Whipsaw Phase Integration (`rust/src/motion.rs`):** Critically/under-damped second-order springs drive every mode morph, dark/light crossfade, energy bloom, frost freeze, and Focus Mode transition; all dynamic-rate shader and satellite orbit phases are monotonically integrated in `f64` with exact wrap periods and precision-safe `0.1031` hashing so multi-hour live sessions remain silky smooth with zero backward whipsaw or precision drift.
- **Strict 0 FPS Idle / Tray / Minimized Freeze (`rust/src/motion.rs`, `rust/src/app/optical.rs`):** Automatically halts GPU redraws and drops the UI timer to 0 Hz when stopped and settled, hidden to tray, minimized/occluded, or set to Reduced Motion (`Glow = None`) / High Contrast AAA.

### Studio UX — Focus Mode, Vocal Sky Observatory, Spotlight Command Palette & Appearance Studio (`ui/*.slint`, `tokens.toml`, `build.rs`, `assets/`)
- **Acoustic Aquarium Focus Mode (`F` / `ui/focus_mode.slint`):** Edge-to-edge distraction-free performance view showcasing the centered raymarched Vocal Core, orbiting DSP satellites, live Pitch Ribbon, instant Dark ↔ Porcelain toggle, and frosted floating transport dock.
- **Voice Coach 1:1 Vocal Sky Observatory (`VOCAL_SKY_FS`, `ui/coach.slint`):** Native-pixel constellation starfield plotting every completed practice session as an interactive star (height = in-zone accuracy %, size = duration, Champagne Gold Personal Best halo) with a scarce-gold trophy strip alongside the multi-DPR-locked `13:9` Pitch Corridor & 2D `F1 × F2` Vowel Space.
- **Spotlight Command Palette (`Ctrl+K` / `ui/command_palette.slint`):** Fuzzy-searchable keyboard command launcher for workspaces, built-in & custom presets, Persona voices, engine toggles, Focus Mode, and themes.
- **Orthogonal Appearance Studio & Embedded SIL OFL Typography (`tokens.toml`, `ui/{theme,system,dialogs}.slint`, `assets/fonts/`):** Single-source-of-truth design tokens (`build.rs` codegen) pairing **3 Surfaces** (*Obsidian Studio*, *Sunlit Porcelain Paper*, *Pure OLED Black*) × **7 Energy Spectra** (*Auto Vocal*, *Prism*, *Aurora*, *Ember*, *Mint*, *Mono*, *Custom HSV*) × orthogonal **WCAG AAA High-Contrast Dark & Light** modes, **4 Glow Tiers** (*None / Subtle / Vivid / Ultra*), and bundled **Space Grotesk**, **Inter**, and **JetBrains Mono** fonts.
- **Redesigned Vocal Prism Icon (`assets/icon.{svg,ico}`, `assets/icons/*.png`):** Fresh faceted prismatic voice-wave emblem shipped across SVG, Windows `.ico`, desktop icons, and in-app titlebar branding.

### Six-Pass Full-Codebase Hardening & Visual/WCAG Verification
- **WCAG 2.1 AA/AAA Mathematical Verification (`rust/src/{theme,charts}.rs`, `ui/{theme,components}.slint`, `tokens.toml`):** Enforced ≥ 4.5:1 AA across all 7 built-in spectra and 100% of the 24-bit Custom HSV Accent space (including translucent chips, selected cards/combos, CTA hover/pressed states, audio-error tinting, top gloss clearance, and rasterized chart labels) and ≥ 7.0:1 AAA across both High-Contrast Dark and High-Contrast Light.
- **C11 Engine, Lifecycle, GPU & UI Polish (`src/`, `rust/src/`, `ui/*.slint`):** Fixed GTCRN mutex-safe synchronous reload, Slint `TouchArea` single/double-click orb activation, dynamic tooltip lifecycle, X11/Wayland/Windows minimize/restore parity, `--demo` live/stopped optical & dock badge sync, `RenderingTeardown` GPU cleanup, Persona auto-pitch standby labels, and `FocusBus` keyboard/AccessKit recovery across modals, Focus Mode, and Command Palette.

## 4.3.0 (2026-12-25)

Major architecture, real-time safety, security, accessibility, and cross-platform polish release following a five-stage architectural overhaul and two full-codebase security & bug audits.

### Modular C11 Engine, Zero-Mutex Real-Time Neural Workers & CLAP 1.2 Hardening (`src/`, `plugins/clap/n3k0_clap.c`, `voicechanger_engine.c`)
- **Modular C11 Architecture & Single-Source-of-Truth Parameters (`scripts/c_sources.env`, `src/n3k0_params.h`, `src/n3k0_{dsp_core,neural,session,linux_audio,win_audio}.c`):** Split the monolithic C engine into focused translation units with a single canonical manifest consumed by `build.rs`, `build.sh`, `build_win.sh`, `CMakeLists.txt`, `PKGBUILD`, Flatpak, and CI, plus an X-macro SSOT parameter table verified by compile-time/unit ABI layout assertions between C11 and Rust FFI.
- **Wait-Free Real-Time Neural Pipelines (`src/{gtcrn_denoise,neural_polish,rvc_engine}.h`):** Replaced audio-thread mutexes in GTCRN, FlashSR, and RVC v2 with wait-free SPSC atomic queues and `eventfd` (Linux) / `CreateEventA` (Windows) wakeups; added 3-frame sample-exact GTCRN async priming with anti-livelock backoff and worker-private attenuation; preserved FlashSR `work_ok` fallback on runtime inference failures; captured RVC `job_gen` at submit time to prevent stale cross-generation audio injection; validated upper bounds on ContentVec/FCPE/SwiftF0 ONNX tensor dimensions before `int` narrowing; and ensured worker-startup failures cleanly fall back instead of running synchronous ONNX inference on the RT thread.
- **RT Safety, Teardown & Security (`src/{dsp_math,ort_shared,trackers}.h`, `src/n3k0_{dsp_core,engine_api,session,win_audio}.c`, `voicechanger_engine.c`, `plugins/clap/n3k0_clap.c`):** Added self-healing `!isfinite` resets in SVF, biquad, and limiter stages; replaced `qsort()` in trackers with inline insertion sort; eliminated mutex holds across log/host callbacks via atomic inflight counters (with `Sleep(1)` on Windows); guarded Windows CLI `SIGINT`/`SIGTERM` console handler teardown with an inflight drain; added 3-state atomic Windows monitor prefill gating and `LoadLibraryExW` safe search flags; added `-Wl,--exclude-libs,ALL` across all Linux & MinGW CLAP targets (`clap_entry`-only exports); and hardened CLAP event-size, parameter-clamping, and `constant_mask` handling.

### Reactive Rust Studio, 0 Hz Idle Loop, Security & Windows/Linux Audio Parity (`rust/src/`, `crates/n3k0-ipc/`)
- **Modular Controller, State Machines & 0 Hz Idle Event Loop (`rust/src/app/`, `rust/src/audio_sys/`, `rust/src/vbcable/`):** Split `app/` and `audio_sys/` into clean modules with typed FSMs (`EngineState`, `ActiveModal`, `CoachState`, `CalibState`, `ReconnectState`), `DirtyFlags` selective UI sync, coalesced `<1 ms` event-loop wakeups, instant self-pipe/event server shutdown across IPC, HTTP API, and VRChat OSC, and true 0 Hz idle timer pause (including HiDPI `ScaleFactorChanged` re-rendering and `--demo` mode isolation).
- **Serialized Durable Config Saves & Precision Undo/Redo (`rust/src/config.rs`, `rust/src/app/{core,state,engine_coord,callbacks/}.rs`):** Serialized `config.json` writes behind a process-wide lock with unique temp paths and monotonic generation skipping so background worker saves can never race or overwrite newer synchronous saves; implemented field-by-field diff Undo/Redo (`ConfigUndoSnap::apply_with_peer`), coalesced no-op popping, Persona voice-switch RVC undo pruning, single-entry dock gate drags, and sibling `.index`/`.npy` fallback on Persona auto-select and profile restore.
- **HTTP, OSC, Diagnostics & Default-Mic Security Hardening (`rust/src/integrations/`, `rust/src/audio_sys/`):** Rejected `Transfer-Encoding`, missing/empty `Host` on HTTP/1.1 & POST, non-colon header lines, and signed `Content-Length` values in the local HTTP API; fixed a `rosc 0.11` non-`,` type-tag prefix bypass and added iterative `#bundle` depth/alignment/bracket caps in VRChat OSC; added Unicode case-insensitive Windows home/user redaction and `connected_apps` redaction in diagnostics; bounded profile/preset JSON imports; guarded Linux `pactl`/`pw-link` arguments with `--`; and expanded Windows Core Audio default-mic capture/restore across `eConsole`, `eMultimedia`, and `eCommunications` roles including superseded-start recovery.

### Slint 1.19 Accessibility, Focus Recovery, Themes, Charts & Packaging (`ui/*.slint`, `rust/src/{charts,theme}.rs`, `install-linux.sh`, `.github/`)
- **Complete AccessKit Screen-Reader & Keyboard Support (`ui/*.slint`):** Added `accessible-checkable`, `accessible-action-default`, `accessible-expandable`/`expanded`, `accessible-delegate-focus` on `SegmentedControl` and `StudioCombo` popups, numeric AccessKit values on `ThinBar`/`StudioSpinBox`/Hue slider, keyboard arrow control on the HSV Accent Picker, and focus recovery when dynamic toasts, Persona cards, or Test Lab takes unmount (plus clearing `FocusBus.focus-owner` on modal `TextInput`s).
- **Layout, Contrast & Chart Fixes (`ui/*.slint`, `rust/src/{charts,theme}.rs`):** Fixed `MiniHudWindow` chip heights and status-dot centering, compact `PresetCard` and `SharePresetModal` layouts at minimum window dimensions, Studio Daylight & High-Contrast AAA contrast polish, clean Pitch Graph left-edge boundary interpolation + visible-window empty state + non-finite guards, and stale hover clearing across workspace/compact transitions.
- **Installer, CI & Test Suite Hardening (`install-linux.sh`, `install.sh`, `build.sh`, `build_win.sh`, `.github/`, `tests/`):** Wrapped `install-linux.sh` in `main()`, added `--proto '=https' --tlsv1.2`, replaced `{64}` regex with `mawk`-portable `length($1) == 64` SHA-256 validation (fixing Ubuntu 22.04 / Debian 12 installs), verified extracted executables before cleaning previous files, made `install.sh` CLAP updates atomic, tightened CI workflow tag validation and CRLF-safe `.env` sourcing, and expanded unit, interactive UI, and installer test coverage to 65 active workspace tests.

## 4.2.3 (2026-12-25)

Bug-fix release resolving HiDPI chart layout jumping across Voice Coach & Voice Studio and fixing live 2D `F1 × F2` Vowel Space & Vocal Weight (`H1*−H2*`) visualization when *"Adapt to my voice"* is disabled.

### HiDPI Layout Stability Across All Workspaces (`ui/{coach,studio,stage,test_lab,dialogs}.slint`, `rust/src/app/ui_sync.rs`)
- **Eliminated HiDPI Chart Oscillation & Width Crushing:** On fractional/HiDPI displays (`1.25×`, `1.5×`, `2.0×`), Slint `Image` widgets reported their physical pixel width (`logical_w × dpr`) as `preferred-width`, creating a layout feedback loop that made the side-by-side **Target Pitch Corridor** and **Resonance & Weight** cards in **Voice Coach** jump/ping-pong continuously and crushed **Parametric EQ** vs **Vowel Space** in **Voice Studio**. Locked `min-width: 0px; preferred-width: 0px;` (and `preferred-height: 0px;` on vertically stretching chart boxes) and wrapped bare `Image` meters (`cweight-box`, `weight-box`, `res-box`, Calibration meter) inside bounded containers across all workspaces.
- **Clamped `len_px` & Coach Header Spacing (`rust/src/app/ui_sync.rs`, `ui/coach.slint`):** Clamped laid-out chart dimensions via `.max(min_v)` instead of snapping to large fallback widths when narrow, aligned `min_v` to Slint `min-height` values, and added header spacing + `overflow: elide` on Coach's *Recent Sessions* card so the title and *Clear* button never touch.
- **Regression Test (`tests/layout_stability.rs`):** Added a multi-DPR (`1.0×`, `1.5×`, `2.0×`) Slint layout-stability test covering Stage, Studio, Coach, and Test Lab asserting ≤ 0.5 px drift and intact 13:9 ratios.

### Always-On Live F1×F2 Vowel Space & Vocal Weight Tracking (`src/{trackers,source_filter,cepstral}.h`, `voicechanger_engine.c`, `rust/src/app/{commands,state}.rs`)
- **Decoupled Live Vowel Formants & Vocal Weight from Adaptation:** Previously, `tt_analyze()` only ran when `auto_formant` (*"Adapt to my voice"*) was enabled and `h12_ema` only updated when both `auto_formant` and `light > 0` were enabled — leaving the 2D `F1 × F2` Vowel Space completely blank and the Vocal Weight bar frozen in Coach & Studio whenever *"Adapt to my voice"* was turned off. Added a `freeze_adapt` mode to `tt_analyze()` and always-on `h12_ema` measurement in `sf_process`/`cep_process` so live `F1`/`F2`, Vocal Weight, and Coach's `Resonance` readout always work (including under Auto A/B bypass and Fixed Shift) while keeping speaker adaptation and Fixed-Shift DSP output 100% frozen when *"Adapt to my voice"* is off.
- **Cleaner Cadence & Silence Fade (`voicechanger_engine.c`, `rust/src/app/commands.rs`):** Avoided dropping `tt_tick` windows on non-voiced/between-hop blocks, relaxed `F3` requirement for display-only `F1`/`F2` updates (keeping strict `F3` + outlier gates for VTL adaptation), stopped stamping stale frozen `(f1, f2)` dots during silence so the 6-second vowel trail fades out naturally, and removed the obsolete *"enable Adapt to my voice"* Coach tip.

## 4.2.2 (2026-12-24)

Post-audit consistency, durability, demo-isolation, Windows edge-case, and CI/test hardening release.

### Config Durability, Window Clamps & Demo Isolation (`rust/src/config.rs`, `rust/src/app/`)
- **Unified Window Geometry Clamps:** Consolidated window width (`1120..=4096`, preserving ultrawide/4K displays across Compact Mode toggles) and height (`680..=2160`, matching UI `min-height: 680px`) onto shared constants across `config.rs`, `app/mod.rs`, and `commands.rs`, pinned with a save/load boundary round-trip test.
- **Durable `config.json` Save & Read Cap (`rust/src/config.rs`):** Added `sync_all()` before atomic `rename` in `save_config` (protecting against zero-byte truncation on power loss) and an 8 MiB streaming read cap in `load_config`.
- **Complete `--demo` Isolation (`rust/src/app/callbacks/{persona,system_modals}.rs`, `rust/src/app/commands.rs`):** Gated Persona callbacks (open folder, ~500 MB base-model downloader, import, refresh, browse index), System/modal disk & browser triggers (backup export/import, diagnostics save, preset JSON dialogs, update check, VB-Cable link), and drag-and-drop file import so `--demo` never creates folders, downloads models, or mutates host files.
- **UI Thread Responsiveness & Defensive Guards (`rust/src/app/{commands,ui_sync,engine_worker}.rs`, `rust/src/audio_sys.rs`, `src/linux_audio.h`):** Removed the obsolete 80 ms UI-thread sleep in `finish_recording` (`wav_stop_all` is fully synchronous), added `.is_finite()` to both `h12_ema` vocal-weight gates (`ui_sync.rs`), tightened the Linux PipeWire sample-play connect timeout to 200 ms, backed `EchoCancel::active()` with a lock-free `AtomicBool`, and wrapped `EngineLifecycleWorker` jobs in a `catch_unwind` watchdog so an unexpected worker panic always reports a terminal error instead of stalling in `"starting"`.

### Windows Edge Cases, C11 Hygiene & CI/Test Hardening (`rust/src/{win_audio,integrations/hotkeys}.rs`, `voicechanger_engine.c`, `src/`, `build_win.sh`, `.github/workflows/`, `tests/suite/`)
- **Windows Installer & Global Hotkey Hardening:** Returned `Failed` (while still running `restore_defaults_if_hijacked`) when `ShellExecuteExW` yields a `NULL` process handle (`win_audio.rs`), unregistered hotkeys cleanly on `hotkeys.rs` init-timeout instead of leaking the message-loop thread, distinguished partial-substring virtual capture rejection (`win_find_device_filtered_ex` in `voicechanger_engine.c`/`n3k0_session.h`) with clearer CLI `--out <virtual-sink>` usage text, documented `n3k0_host_stop` pointer ownership in `src/n3k0_engine_api.h`, and switched `build_win.sh` release copies to atomic `install -m755` + `mv -f`.
- **CI & Expanded Test Coverage:** Enforced `N3K0_REQUIRE_ENGINE=1` in `cli_and_ui.rs` and `.github/workflows/test.yml` (preventing silent CLI/engine test skips), added headless screenshot tests covering Persona, Coach, Test Lab, System, and compact Calibration/Diagnostics modals, and added automatic `gh release create` fallback in `.github/workflows/build.yml` `attach-release`.

## 4.2.1 (2026-12-24)

Full-codebase bug-fix and polish release across the C11 audio/CLAP engine, Rust Windows/Linux audio backends, app lifecycle controller, Slint UI layouts, and packaging scripts.

### C11 Audio Engine & CLAP 1.2 Plugin (`src/`, `plugins/clap/n3k0_clap.c`)
- **Windows Sample Playback, Default Mic & AEC3 Loopback Fixes (`src/n3k0_engine_api.c`, `src/n3k0_session.h`):** Rejected `NULL` playback targets in `n3k0_sample_play_f32` (preventing fallback to Windows' default playback device if `CABLE Input` is active), handled `"default"` microphone selection explicitly on Windows while excluding virtual capture endpoints, and routed Windows WASAPI AEC3 loopback (`dev_loop`) to the user's selected monitor speaker (`mon_id`) when active instead of always defaulting to system default playback.
- **Linux Sample Playback PipeWire/Pulse Fallback (`src/linux_audio.h`):** Honored `N3K0_AUDIO_BACKEND=pulse` in `la_sample_play_f32` and waited for PipeWire stream state (`STREAMING` vs `ERROR`) before committing so broken PipeWire streams cleanly fall back to PulseAudio async playback.
- **CLAP 1.2 Latency Restart Deduplication (`plugins/clap/n3k0_clap.c`):** Tracked `restart_req_lat` atomically so latency changes while active request a host restart once per latency transition rather than spamming `request_callback()` at ~187 Hz until the host restarts.

### Windows & Linux Audio Backends, Installer & Integrations (`rust/src/{win_audio,audio_sys,engine_ffi}.rs`, `rust/src/integrations/`, `installer/n3k0vc.iss`)
- **Windows Audio Direction Filtering, Pair Matching & Installer Recovery (`rust/src/win_audio.rs`, `rust/src/audio_sys.rs`):** Made Windows COM virtual endpoint filtering direction-aware (`eRender` vs `eCapture`), ensured default speaker/mic hijacking restoration also runs on `StillRunningOnQuit` and `TimedOut` outcomes, extended post-exit PnP polling for slow driver registration, cleared stale WASAPI caches on refresh failure, and paired `find_vbcable_sink`/`find_vbcable_source` across complete active sink+source tuples so mixed virtual drivers can never cross-pair.
- **Linux PipeWire AEC Safety & Client Detach (`rust/src/audio_sys.rs`):** Prevented PipeWire `EchoCancel::ensure` from linking `capture.props` with an empty target (which could bind to `N3K0_VoiceChanger_Sink.monitor`), and cleaned dead sink names in `detach_virtual_clients`.
- **Non-UTF8 Device Labels & Thread-Spawn Safety (`rust/src/engine_ffi.rs`, `rust/src/win_audio.rs`, `rust/src/integrations/{osc,updater}.rs`):** Used `String::from_utf8_lossy` when reading native JSON device lists, published bound OSC UDP port before spawning the listener thread with `Acquire`/`Release` ordering, and fixed thread-spawn failure cleanup in `VbCableInstaller` and `BaseModelDownloader`.
- **Windows Installer & Linux Build/Install Hygiene (`installer/n3k0vc.iss`, `build.sh`, `install.sh`, `packaging/flatpak/`):** Added `runasoriginaluser` to Inno Setup `[Run]` entries so launching after elevation preserves Windows UIPI drag-and-drop and owner-only `n3k0vc-ctl.exe` Named Pipe IPC; used atomic `install -m755` replacement in `build.sh` and `install.sh` (preventing `ETXTBSY`/`SIGBUS` on running binaries and live CLAP hosts); fixed Flatpak `StartupWMClass`.

### App Lifecycle Controller & Telemetry (`rust/src/app/`, `rust/src/config.rs`)
- **Lock-Free Telemetry Sequence Guard (`rust/src/app/commands.rs`):** Preserved `self.last_tel.seq` across `poll_telemetry` calls (eliminating redundant ~30 Hz chart/UI redraws on unchanged seqlock snapshots) and reset `last_tel.seq` / `last_spk_sw` on fresh engine start/restart.
- **Startup, Calibration, Backup & Demo Mode Fixes (`rust/src/app/`):** Allowed queuing `Start` while an async `Stop` is draining instead of dropping the request and leaking `pending_wizard_calib`; consumed `pending_wizard_calib` in `--demo`; kept `--demo` 100% isolated from disk recordings/takes; cleared stale Windows `prev_default_source` after restoring defaults; restored previous baseline with a warning if calibration finishes with zero captured speech; deleted cancelled recordings synchronously right after `record_stop`; applied restored theme before refreshing Persona models and closed Calibration on backup import; guarded modal close on preset JSON export; and ignored hidden/minimized windows in `capture_window_geometry`.

### Slint UI Layouts, Focus & HiDPI Visuals (`ui/*.slint`, `rust/src/charts.rs`, `rust/src/app/ui_sync.rs`)
- **Opaque Mini-HUD, Window Min-Width & Zero-Clipping Layouts (`ui/{hud,main,stage,studio,coach,dialogs,system}.slint`):** Switched `MiniHudWindow` from translucent `Theme.card` to opaque `Theme.modal-bg`; enforced `min-width: 1120px` in Full Mode (`440px` in Compact Mode) matching config clamping; made Setup Wizard Steps 1 & 3 and Calibration vowel pills adapt cleanly to Compact Mode (`450×720`) without clipping; kept Live Stage / System VB-Cable banners compact and vertically centered; lowered Voice Studio & Voice Coach chart min-heights with scrollable Coach history so `680px` min-height never clips; hid Linux Wayland shortcut hint on Windows; and fixed the Signal Chain subtitle (`FlashSR`).
- **SpinBox, Focus Rescue & HiDPI Charts (`ui/{components,dialogs,main}.slint`, `rust/src/charts.rs`, `rust/src/app/ui_sync.rs`):** Fixed `StudioSpinBox` `−`/`+` emitting a single stepped `changed` event instead of two while editing; rescued keyboard focus (`Escape`) when the Wizard Step 2 VB-Cable install button unmounts; prevented `"De-Ess"` pill overlap with the `"8k"` axis tick in `EqCanvasState`; rendered HSV SV/Hue pickers at full HiDPI resolution without wrapping `360°` back to `0°`; and synced Calibration meter width to actual modal width.

## 4.2.0 (2026-12-24)

Major Windows usability & reliability release — bringing 1-click out-of-the-box Virtual Mic setup with automatic default-speaker preservation, native Windows *"Make it the system default mic while live"* support, and deep Windows WASAPI feedback-loop & AEC3 loopback hardening.

### 1-Click Windows Virtual Mic Setup & Speaker Preservation (`rust/src/win_audio.rs`, `ui/{dialogs,stage,system,main}.slint`, `installer/n3k0vc.iss`)
- **User-Initiated 1-Click VB-Cable Helper (`rust/src/win_audio.rs`):** Added a built-in Setup Wizard, Live Stage, and System tab **1-Click Install VB-Cable** flow on Windows (works in both `.exe` installer and portable `.zip` builds). Downloads the unmodified official `VBCABLE_Driver_Pack46.zip` directly over HTTPS (`rustls` + `webpki-roots`), enforces exact SHA-256 verification and a pure-Rust ZIP-slip/zip-bomb/symlink/CRC-32 hardened extractor (zero bundled proprietary files; full `www.vb-cable.com` donationware attribution), and launches VB-Audio's own elevated installer (`ShellExecuteExW` under STA COM) with clear exit-code and UAC-cancel handling.
- **Automatic Default Speaker & Mic Preservation (`snapshot_win_defaults` / `restore_win_defaults_if_hijacked`):** Snapshots raw Windows Core Audio endpoint IDs (`eConsole` + `eCommunications`) before driver installation and polls post-exit PnP enumeration to immediately undo Windows auto-promoting `CABLE Input` as the default speaker (preventing the classic *"installing VB-Cable muted my PC"* issue).
- **Compact & Accessible Slint UX:** Added compact missing-cable banner on Live Stage (sized for 1180×744, 450×720 Compact Mode, and 680 px min-height), live progress bars & reboot-required state persistence across Stage/System/Wizard, actionable `"Set up…"` toast on missing-cable Start attempts, focus-rescue when banners unmount, and full keyboard Tab accessibility in modals.

### Windows System Default Mic Parity (`rust/src/win_audio.rs`, `rust/src/audio_sys.rs`, `rust/src/app/`)
- **Native Windows Core Audio Default Device Control (`IMMDeviceEnumerator` + `IPolicyConfig` / `IPolicyConfigVista`):** Unlocked **System → Make it the system default mic while live** on Windows (switching `eConsole`, `eMultimedia`, and `eCommunications` to the paired virtual cable endpoint while live, restoring whichever role points at a virtual mic on stop, live toggle, backup restore, or crash recovery — without ever clobbering a user's deliberate Windows default mic when disabled).
- **Live Device Refresh & Cross-Driver Pairing Fixes:** Paired `find_vbcable_source` with the active virtual playback sink tuple, cached `vmic_display` on `StudioController` (eliminating UI-thread WASAPI enumeration stalls), avoided double WASAPI scans on refresh, and pinned live mic selection against `prev_default_source` so refreshing devices while `set_default_mic` is active never jumps the dropdown to `sources[0]`.

### Windows WASAPI C11 Feedback-Loop, AEC3 Loopback & Audit Fixes (`src/n3k0_session.h`, `voicechanger_engine.c`, `src/n3k0_engine_api.c`, `Cargo.toml`)
- **Hardened Windows Self-Capture & Doubling Guards:** Added C11 virtual capture/playback filtering (`win_find_device_filtered`) so substring fallback can never bind `in_dev`, `mon_dev`, or Test Lab sample playback to a virtual cable (`CABLE Output` / `CABLE Input`), added resolved `ma_device_id` collision checks (`memcmp(mon_id, out_id)`), and explicitly failed `WorkerJob::Start` before touching system defaults if no physical microphone is available.
- **Windows WASAPI AEC3 Loopback Fix (`src/n3k0_session.h`):** Pinned `dev_loop` strictly to a real non-virtual speaker endpoint instead of `NULL` (preventing AEC from capturing `CABLE Input` and cancelling the user's own voice), fixed delay-hint sign and trim stability, and added loopback disconnect detection with graceful warning.
- **Clean Manifest & Tests:** Moved `libc` under `[target.'cfg(unix)'.dependencies]` (zero Windows unused-dependency warnings), updated `THIRD_PARTY_LICENSES.md`, and added unit tests covering safe ZIP extraction, ZIP-slip/reserved-name/partial-cleanup/CRC-32 guards, and Windows endpoint matching.

## 4.1.0 (2026-12-23)

Comprehensive architectural, performance, visual-craft, and testing upgrade across the entire Rust + Slint + C11 workspace — eliminating all transitive GLib dependencies, cutting test-suite runtime by ~10× via a pure-Rust parallel integration suite, and delivering full `v3.1`+ Studio parity and tactile polish.

### Cargo Workspace, Zero-GLib Security & Release Optimization (`Cargo.toml`, `crates/`, `build.rs`, `rust/src/integrations/`)
- **Workspace Crate Split (`crates/n3k0-ipc`, `crates/n3k0vc-ctl`):** Extracted zero-dependency shared IPC into `n3k0-ipc` and moved `n3k0vc-ctl` into its own lightweight crate (~0.6 MB standalone CLI with zero Slint or DSP linkage).
- **Zero GLib / Native Win32 Tray (`rust/src/integrations/tray.rs`):** Replaced `tray-icon` with pure native Win32 `Shell_NotifyIconW` + `CreatePopupMenu` via `windows-sys` on Windows (and `ksni` on Linux), completely removing `glib` / `gtk` from `Cargo.lock` and closing the upstream GLib security advisory.
- **Modular Integrations & Custom Global Hotkeys (`rust/src/integrations/`):** Split `integrations.rs` into focused modules (`lock`, `http_api`, `osc`, `tray`, `hotkeys`, `updater`, `diagnostics`) and added full `cfg.hotkeys` string parser for custom Windows global shortcuts.
- **Build & Binary Optimization (`Cargo.toml`, `build.rs`, `build.sh`):** Deduplicated `tiny-skia 0.12`, `png 0.18`, `base64 0.23`; added `[profile.release]` (`opt-level = "s"`, `lto = "fat"`, `panic = "abort"`, `strip = "symbols"`, hot-path `opt-level = 3`) and `[profile.dev.package.*]` fast debug charts; added `N3K0_MARCH_V2=1` x86-64-v2 release tuning and Windows `VS_VERSION_INFO` (`4.1.0.0`) + PerMonitorV2 HiDPI / `asInvoker` manifest embedding.

### C11 Engine FFI, Lock-Free Telemetry & Native Audio (`src/`, `voicechanger_engine.c`, `rust/src/{engine_ffi,audio_sys}.rs`)
- **Wait-Free Atomic Seqlock Telemetry & Shared Live Session (`src/n3k0_session.h`, `src/n3k0_engine_api.{h,c}`):** Eliminated `pthread_mutex_lock` in `n3k0_host_poll_telemetry` via atomic seqlock snapshots, moved RT parameter mirrors (`g_rt_mon_enable`, `g_rt_np_en`, `g_rt_dn_*`, `g_rt_spec_en`, `g_rt_rvc_en`) to lock-free atomics, and deduplicated the PipeWire/PulseAudio/WASAPI live processing loop into shared `src/n3k0_session.h`.
- **Zero-Fork Native Linux Device Enumeration (`src/linux_audio.h`, `rust/src/audio_sys.rs`):** Added `la_list_linux_devices_json` over `libpulse` (`pa_context_get_source_info_list` / `pa_context_get_sink_info_list`) to eliminate periodic `pactl` subprocess spawning.
- **Pure-Rust `symphonia` Audio Decoding & Monitor-Targeted Playback (`rust/src/audio_sys.rs`, `src/n3k0_engine_api.c`, `src/linux_audio.h`):** Replaced required `ffmpeg` calls with built-in `symphonia 0.5` decoding (MP3, FLAC, OGG/Vorbis, AAC, M4A, WAV) + cubic resampling, and added in-memory `n3k0_sample_play_f32` playback (WASAPI + PipeWire/Pulse) targeting the user's selected monitor device without temp files or subprocesses.
- **In-Process Offline Scheduled-Param & Cancel FFI (`n3k0_host_process_offline_ex`, `n3k0_host_test_gtcrn_async_zero_gap`):** Exposed full scheduled mid-stream parameter switching, cooperative cancellation, detailed `OfflineStats`, and cross-platform GTCRN async-load regression hooks directly via FFI.

### HiDPI Vector Visualizers, Slint Studio Polish & Async Architecture (`ui/*.slint`, `rust/src/{charts,app/*,config}.rs`)
- **HiDPI `tiny-skia` Engine (`rust/src/charts.rs`):** Upgraded every chart to render at exact logical × `dpr` physical resolution with zero-copy `Image::from_rgba8_premultiplied`, rasterized glyph alpha-mask caching, static background layer caching (Pitch Graph, Parametric EQ, Vowel Space), `fontdb` + IPA/symbol fallback + crisp vector indicators (zero missing-glyph boxes on any OS), `MeterSmoother` peak-hold & clip latching, draggable Mic gate threshold, and an interactive **HSV Accent Color Picker**.
- **Tactile Slint Studio Widgets & Interactions (`ui/*.slint`):** Added ambient radial studio glows, specular top card highlights, keyboard `FocusScope` rings & AccessKit accessibility across all controls, animated sliding `Segmented` pills, preset-default ghost marks + `Shift`-drag `0.15×` fine precision + mouse-wheel nudging on sliders, double-click reset & click-to-type inline `ParamRow` editing, themed scrollbars, multi-item `ToastStack` with action buttons & dismiss, Monitor popover with device switcher, draggable Mini-HUD with Restore button, 2-column Persona card grid & dashed DropZone, and selectable Diagnostics text.
- **Modular `rust/src/app/` & Non-Blocking Runtime:** Decomposed monolithic `app.rs` into typed `UiEvent` queue + modular submodules (`state`, `engine_worker`, `ui_sync`, `commands`, `demo`, `headless`, `callbacks/*`), moved engine start/stop onto a dedicated background `EngineLifecycleWorker` thread with **hotplug auto-reconnect** (3 retries + fallback mic + cancellable toast), converted all 8 file pickers to non-blocking `rfd::AsyncFileDialog`, wired OS drag-and-drop & window geometry persistence (`window_w/h/x/y/maximized`), idle-gated the 60 Hz UI timer via `DirtyFlags`, and closed all remaining `v3.1` parity items (Share Codes `pitch_mode`/`auto_formant` + Undo, live `spk_sw` toast, `h12_est` persistence, Signal Chain FlashSR toggle + auto-exit Simple Mode, auto-play on Test Lab record/file render).

### Pure-Rust Parallel Test Suite & Zero-Python CI (`tests/suite/`, `.github/workflows/`)
- **Unified Pure-Rust Parallel Suite (`tests/suite/`):** Ported all offline DSP oracles, speaker-adaptation tests, cross-platform **CLAP 1.2 ABI host** (runs natively on both Linux and Windows), ONNX Runtime neural tests (FlashSR, GTCRN toggle + async-load zero-gap, synthetic RVC), headless Slint screenshots, `n3k0vc-ctl` CLI checks, and isolated PipeWire smoke test into Rust — removing Python and `requirements-dev.txt` completely from development & CI.
- **Cached Fast CI (`.github/workflows/test.yml`, `build.yml`):** Added SHA-pinned `Swatinem/rust-cache`, MSYS2 package caching (`cache: true`), and cached ORT downloads on both Linux and Windows runners, plus `N3K0_MARCH_V2=1` Linux release builds.

## 4.0.0 (2026-12-23)

Major architectural milestone: **native Rust + Slint 1.19 Studio rewrite** linking our battle-tested C11 DSP engine directly in-process, replacing the Python / PySide6 / PyInstaller stack completely with single compiled native binaries across Linux and Windows, verified through a 7-pass adversarial correctness & security audit down to zero leftover findings.

### Native Rust + Slint Studio & In-Process C11 FFI (`Cargo.toml`, `build.rs`, `rust/src/`, `ui/`, `src/n3k0_engine_api.{h,c}`)
- **Zero Python, Zero Qt, Zero Subprocess IPC:** Rebuilt the entire desktop studio and `n3k0vc-ctl` CLI in native **Rust + Slint 1.19** (`n3k0-voice-changer` / `N3K0VoiceChanger.exe` and `n3k0vc-ctl`), removing `app.py`, `n3k0vc/`, `PySide6`, `PyInstaller`, and `.venv` runtime setups. Prebuilt Linux and Windows releases start near-instantly and have zero Python/Qt runtime dependencies.
- **In-Process C11 Engine Host (`src/n3k0_engine_api.{h,c}`, `rust/src/engine_ffi.rs`):** Linked `voicechanger_engine.c` + `src/*.h` + `aec_win.cpp` (Windows WebRTC AEC3) directly into the Rust application via a lock-free C11 ABI (`n3k0_host_*`) — **100% identical DSP and voice quality** (HNM-PSOLA v2, Bark/GTCRN denoiser, FlashSR polish, True-Envelope Cepstral, RVC v2 Persona + SwiftF0 + FAISS) with zero text-pipe parsing overhead.
- **Full 6-Workspace UI/UX Parity & Vector Charts (`ui/*.slint`, `rust/src/app.rs`, `rust/src/charts.rs`, `rust/src/theme.rs`):** Preserved and refined all 6 workspaces (*Live Stage*, *Voice Studio*, *Persona*, *Voice Coach*, *Test & Audition Lab*, *System*), all 6 WCAG AA/AAA verified themes (*Midnight Studio*, *Deep Abyss*, *Studio Daylight*, *Pure OLED*, *High Contrast AAA*, *Custom Accent*), custom `tiny-skia` + `ab_glyph` vector visualizers (Pitch Graph, 32-band Bark FFT + 4-band Parametric EQ, 2D `F1 × F2` Vowel Space, `H1*−H2*` Vocal Weight Meter, Signal Chain, dual Original/Changed Waveform scrubber), Setup Wizard, 2-phase Calibration, Diagnostics exporter, Share Codes, `.n3k0profile` full backup/restore, floating click-through Mini-HUD, and zero-display software headless `--screenshot` rendering.
- **100% `config.json` Backwards Compatibility (`rust/src/config.rs`):** Seamlessly reads existing `v3.x` configs, presets, speaker adaptation profiles, Coach session history, Persona profiles, and backups with strict bounds sanitization.

### 7-Pass Adversarial Security, Concurrency & Correctness Hardening
- **C11 Engine, PipeWire & Atomic Concurrency (`voicechanger_engine.c`, `src/n3k0_dsp.c`, `src/linux_audio.h`, `src/rvc_engine.h`, `neural_polish.h`):** Upgraded shared parameter seqlocks to strict C11 atomic-word operations (`n3k0_seqlock_write_words` / `read_words`), pinned `libpipewire-0.3` for process lifetime (`la_acquire_pw_api`) and guarded `pw_buffer::requested` for PipeWire < 0.3.49/0.3.50 (Ubuntu 22.04 LTS) compatibility, fixed PA `ml_stop` before `ctx_errno`, guarded `np_reset_state` / `np_load_thread` and `rvc_ctrl_loop` loading races, fixed offline `n3k0_host_process_offline_f32` overflow bounds, and verified zero warnings under GCC, Clang (`-Wshadow -Wnull-dereference -Wuninitialized -Warray-bounds`), and MinGW-w64 (`-Werror`).
- **Rust Backend & IPC/HTTP Security (`rust/src/integrations.rs`, `rust/src/audio_sys.rs`, `rust/src/config.rs`):** Added `Host` DNS-rebinding validation, `Origin`/`Sec-Fetch-Site` CSRF enforcement, and `HttpConnGuard` concurrency caps on the opt-in Local HTTP API; added fail-closed owner-only SDDL DACLs, `PIPE_REJECT_REMOTE_CLIENTS`, persistent `WinPipeHandle`, overlapped cancel, and `ERROR_PIPE_BUSY` retry loops on Windows Named Pipes; enforced symlink-verified `0700` POSIX IPC directories; hardened `ureq` + `rustls` (`webpki-roots` + per-read timeouts + SHA-256 verification) for optional RVC base-model downloads; enforced `PRESET_KEYS` allowlisting and bounded decompression/size limits on Share Codes and JSON/profile imports; fixed concurrent `ffmpeg` stderr draining and Windows `\\?\` path stripping.
- **Slint UI Lifecycle & Focus Integrity (`ui/*.slint`, `rust/src/app.rs`):** Introduced `PendingWindowOps` to defer `MiniHudWindow::new()`, `.show()`, `.hide()`, and `slint::quit_event_loop()` strictly outside `RefCell<StudioController>` borrows (eliminating Slint 1.19 `ChangeTracker` reentrancy panics); split `focus-shortcuts()` vs `commit-and-refocus()` and hardened `StudioSpinBox` commit/blur semantics across Persona, Test Lab, and System workspaces.

### Packaging, CI & Test Suite (`build.sh`, `build_win.sh`, `install*.sh`, `installer/`, `packaging/`, `.github/workflows/`, `tests/`)
- **Prebuilt Native Linux & Windows Releases:** Linux release tarballs now ship precompiled x86_64 binaries (`n3k0-voice-changer`, `n3k0vc-ctl`, `voicechanger_engine`, `N3K0VoiceChanger.clap`, `ort/`, `assets/`) built on Ubuntu 22.04 for broad distro glibc compatibility; `install-linux.sh` installs in seconds with zero Python/compiler prerequisites and automatically cleans up legacy v3 `.venv` files. Windows releases bundle the native Inno Setup installer (`n3k0-voice-changer-4.0.0-windows-x64-setup.exe`), portable `.zip`, DirectML GPU runtime, WebRTC AEC3, `n3k0vc-ctl.exe`, and `N3K0VoiceChanger.clap` with embedded `.ico` icon resources.
- **Updated CI & Tests:** Switched `.github/workflows/test.yml` & `build.yml` to Rust + MSYS2 UCRT64 (`mingw-w64-ucrt-x86_64-rust`) with `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` (11 Rust unit/security/WCAG/FFI tests), C11 `-Werror` + CMake + CLAP 1.2 real C host harness, GTCRN/RVC ONNX tests, offline DSP/adaptation oracles, native headless `--screenshot` tests, and live isolated PipeWire GUI + IPC smoke test (`tests/gui_smoke_test.py`).

## 3.1.0 (2026-12-23)

Comprehensive quality-control, DSP/CLAP hardening, cross-feature integration, and Studio UI/UX overhaul across the entire C/C++, Python Qt 6, packaging, and test stack.

### C/C++ Engine, DSP Transitions, RVC v2 & CLAP 1.2 Plugin (`src/*.h`, `src/n3k0_dsp.c`, `plugins/clap/n3k0_clap.c`, `voicechanger_engine.c`, `CMakeLists.txt`)
- **Click-Free Mode Switches & Exact Dry/Wet Alignment:** Added smooth 5.33 ms raised-cosine crossfades on Bark pre-denoiser activation/deactivation, FlashSR toggle, and RVC→DSP fallback exit; unified dry-signal delay alignment (`dry_aligned`) across Bark, GTCRN, and PSOLA/Cepstral boundaries; reset STFT/OLA/cepstral/HNM/RT-ring state cleanly on mode flips and engine restarts.
- **CLAP 1.2 Spec Compliance & State Persistence (`plugins/clap/n3k0_clap.c`, `src/n3k0_dsp.c`):** Added full `clap.state` save/load (`N3K0` versioned header), followed CLAP 1.2's `host->request_restart()` contract for latency changes while active (calling `hl->changed()` inside `activate()`), preserved host-automated real-time parameters across `plug_reset()`, and verified strict `-Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror` builds across Linux & Windows.
- **Audio Backend, Ring & RVC Hardening (`src/rt_ring.h`, `src/linux_audio.h`, `src/ort_shared.h`, `src/rvc_engine.h`, `src/gtcrn_denoise.h`, `voicechanger_engine.c`):** Fixed Windows WebRTC AEC3 render-clock cadence (preventing 480-vs-256 frame mismatches from injecting zero-holes), raised `rt_ring_pop_play*()` effective ASRC target floor for 512/960-frame PulseAudio & Windows endpoints, switched PipeWire/PulseAudio stall watchdogs to monotonic `CLOCK_MONOTONIC`, fixed `pa_tlength_inflated` locking and 2× zero-padded FFT spectrum scaling, hardened `rt_ring` underflow/`memmove` overlap safety, `ort_shared.h` ref-counted teardown, `rvc_engine.h` stale-load cancellation/overflow bounds, and `--offline` `DONE` `final_latency` reporting.

### Studio UI/UX Overhaul & Visual Polish (`n3k0vc/`)
- **Zero-Scroll Live Stage & Balanced Voice Studio (`n3k0vc/main_window.py`, `n3k0vc/widgets.py`, `n3k0vc/charts.py`):**
  - Rebalanced Live Stage so it fits cleanly at `1140×740` with zero vertical scrollbar: integrated `Adapt to my voice` directly into *Your voice profile*, relocated full Pre-Denoiser & FlashSR controls to Studio's *Input Cleanup, Dynamics & Polish* card while adding a 1-click Quick Pre-Denoiser bar (`Off · Bark 5ms · GTCRN`) on Stage (accessible even in Simple Mode), and added a clear Persona-active notice banner on Live Stage.
  - Added Top Bar visual hairlines (`#Divider`), a quick **Monitor ▾** popover (output device + volume presets), kept **Mute** accessible in Compact Mode (`<= 470 px`), and separated the bottom telemetry bar into a fixed-width `#StatusPill` + steady monospace readout.
  - Upgraded **Mini-HUD** with a Mute button, close button, live output level bar, `NoFocus`, and saved screen-clamped position (`hud_pos`).
  - Fixed `ParametricEQCanvas` translucent node pills, `SignalChainStrip` proportional sizing (zero label truncation + bypassed/muted LEDs), `PitchGraph` dynamic badge & Persona target-range sync, `WaveformPlayer` drag-to-scrub + hover timestamps, and theme-tinted SVG arrows for `QComboBox`/`QSpinBox`.
- **Full WCAG AA/AAA Theme & Toast Contrast (`n3k0vc/design_tokens.py`, `n3k0vc/theme.py`, `n3k0vc/widgets.py`):** Verified hover stops, dark red legibility, Daylight amber/target-line contrast, High-Contrast AAA Fem/Masc variants, distinct Fem/Masc palettes for Midnight & Abyss, Custom accent contrast enforcement, and live theme-recoloring on active `ToastStack` notifications.
- **Dialogs, Coach, Persona, Test Lab & System (`n3k0vc/dialogs.py`, `n3k0vc/rvc_tab.py`, `n3k0vc/workspaces/`):**
  - `SetupWizardDialog` stages microphone & room-noise selections until Finish, checks buttons, refreshes mics, and dynamically reflects live virtual mic & HTTP port without clipping; `CalibrationDialog` snapshots/restores previous profile on Cancel/Escape, refreshes theme live, and fixes Qt `&&` mnemonics.
  - `CoachWorkspace` preserves pre-session bypass state, auto-stops cleanly on workspace/Simple/shutdown exit, syncs to Fem/Masc mode, adds a 1-click *Start Engine* contextual banner and *Clear* history button.
  - `PersonaTab` auto-disarms cleanly on engine `rvc=-1` error, excludes primary voice from Morph Voice B, resets `rvc_morph` when Voice B cleared, verifies base SHA-256 on *Re-check*, hides inactive pitch slider, and uses a sleek `#DropZone` empty state.
  - `TestLabWorkspace` adds Quick Preset buttons, Take History delete (preserving shared audition dry takes), full-duration chunked waveform peak extraction, smart WAV finalization polling, and strict paired-dry playback guards.
  - `DiagnosticsDialog` adds *Save Report…*, *Copied ✓* feedback, and automatic home-directory / OS username redaction.

### Cross-Feature Integrations, Packaging, CI & Test Suite (`n3k0vc/integrations.py`, `bin/n3k0vc-ctl`, `packaging/`, `.github/`, `tests/`)
- **Sync HTTP/IPC Dispatch & OSC `#bundle` (`n3k0vc/integrations.py`, `n3k0vc/main_window.py`, `bin/n3k0vc-ctl`):** Synchronous HTTP `/cmd` dispatch returning real `ok`/error JSON, `n3k0vc-ctl` accurate exit codes, recursive OSC `#bundle` parsing, `/n3k0/persona` / `/n3k0/monitor` / `/n3k0/toggle` endpoints, `flashsr` CLI command, and case-insensitive preset matching.
- **Packaging, Scripts & CI (`launch.sh`, `build.sh`, `installer/n3k0vc.iss`, `packaging/`, `.github/workflows/`):** Added offline-safe `requirements.txt` hash refresh in `launch.sh`, `${CC}/${CFLAGS}/${LDFLAGS}` support in `build.sh`, graceful close & `licenses` cleanup in `n3k0vc.iss`, Flatpak portal RT note, Scoop `checkver`/`autoupdate`, WinGet `UpgradeBehavior`, Windows CMake/Ninja CI test, and Linux tarball CLAP + `n3k0vc-ctl` smoke tests.
- **Expanded Verification (`tests/`):** Updated CLAP C host harness for CLAP 1.2 restart & `clap.state` persistence, enabled `RtRing`/FAISS harnesses cross-platform, and added click-free transition, full WCAG contrast matrix, offscreen zero-clipping layout, cross-feature sync, and version-consistency tests.

## 3.0.5 (2026-12-22)

Public open-source release readiness update adding complete third-party license notices and release bundling, SHA-256 verification for optional Persona base-model downloads, least-privilege SHA-pinned CI workflows with mandatory ONNX Runtime test coverage, community/security documentation, and populated package-manager checksums.

### Supply Chain, Licensing & CI Hardening
- **Third-Party License Notices & Release Bundling (`THIRD_PARTY_LICENSES.md`, `.github/workflows/build.yml`, `packaging/`):** Added `THIRD_PARTY_LICENSES.md` with full attribution notices and a GPL-3.0 Section 7 runtime-linking clarification for DirectML, ONNX Runtime, and MSVC/platform runtimes; bundled upstream ONNX Runtime (`LICENSE`, `ThirdPartyNotices.txt`) and Microsoft DirectML (`LICENSE.txt`, `ThirdPartyNotices.txt`) license files inside Linux and Windows release archives.
- **Pinned & SHA-256-Verified RVC Base Downloads (`n3k0vc/config.py`, `n3k0vc/rvc_tab.py`, `tests/unit_test.py`):** Pinned `vec-768-layer-12.onnx` and `fcpe.onnx` download URLs to immutable HuggingFace commit SHAs and enforced streaming SHA-256 verification before installing downloaded files, backed by new unit test coverage.
- **CI Security & Mandatory ONNX Runtime Tests (`.github/workflows/test.yml`, `.github/workflows/build.yml`, `tests/unit_test.py`):** Installed SHA-256-verified ONNX Runtime on both Linux and Windows CI runners with `N3K0_REQUIRE_ORT=1` (0 ORT skips across all 4 neural test paths), pinned all third-party GitHub Actions to commit SHAs, and isolated `contents: write` strictly to a dedicated `attach-release` job.

### Open-Source Readiness & Packaging
- **Community & Security Docs:** Added `SECURITY.md`, `CONTRIBUTING.md`, `packaging/README.md`, and structured `.github/ISSUE_TEMPLATE/` + `PULL_REQUEST_TEMPLATE.md`; updated `README.md`, `docs/banner.svg`, `install-linux.sh`, `n3k0vc/__init__.py`, and `--demo` device labels for public distribution.
- **Populated Package Manifests (`packaging/`):** Updated `packaging/scoop/n3k0-voice-changer.json`, `packaging/winget/N3K0CH1.N3K0VoiceChanger.yaml`, and `packaging/aur/PKGBUILD` to `3.0.5` with verified release SHA-256 checksums.

## 3.0.4 (2026-12-22)

Round 7 post-v3.0.3 audit polish release eliminating the GTCRN neural denoiser toggle gap, making CLAP plugin processing wait-free with timed automation events, moving large Persona file imports off the GUI thread, hardening `$XDG_RUNTIME_DIR` IPC and SHA-256 release verification, and adding fast/Qt test splitting plus synthetic RVC runtime coverage.

### DSP, RT Ring & CLAP 1.2 Plugin (`src/gtcrn_denoise.h`, `src/rt_ring.h`, `src/n3k0_dsp.*`, `plugins/clap/n3k0_clap.c`, `voicechanger_engine.c`)
- **Zero-Gap Click-Free GTCRN Activation & Mode Switching (`src/gtcrn_denoise.h`, `voicechanger_engine.c`):** Added `gtcrn_prime()` to pre-prime GTCRN's FIR + 2-frame STFT/COLA state from `dn_dry_ring` on mid-stream toggles *and* async model-load completions, paired with a 5.33 ms raised-cosine crossfade across both denoised `mono` and `dn_dry_ring` alignment taps — eliminating the 516-sample silence gap and 27 ms jump on live activation or Bark→GTCRN handoff.
- **CLAP 1.2 Wait-Free Processing, Timed Events & Input Guards (`plugins/clap/n3k0_clap.c`, `src/n3k0_dsp.{h,c}`, `voicechanger_engine.c`):**
  - Replaced `inst_lock` on the audio thread with a wait-free seqlock (`inst_pub_seq`) plus lock-free `n3k0_dsp_set_param_rt()` and atomic `pvals_dirty_mask` in `par_flush()` so `plug_process()` never acquires a mutex.
  - Drained `CLAP_EVENT_PARAM_VALUE` events inside the frame loop at `hdr->time <= i` (block-accurate at every 256-sample boundary across arbitrary host buffer sizes), zero-filled valid outputs on early returns, and sanitized each stereo input channel individually with `isfinite()`.
- **Honest Ring-Overflow Telemetry & Engine Guards (`src/rt_ring.h`, `src/linux_audio.h`, `src/n3k0_dsp.c`, `voicechanger_engine.c`):**
  - Counted `rt_ring_push()` overflows in atomic `producer_drops` and folded them into both Linux `linux_audio_xruns()` and Windows `e.io_xruns`.
  - Gated `e->gtcrn.active` in `n3k0_calc_lat_locked()` on atomic `e->gtcrn.available` (fixing the async-loader data race), warned & ignored `--mon` targeting `--out`/virtual sinks, warned when `--set-at` is passed in live mode, and corrected stale comments in `src/psola.h` and `src/gtcrn_denoise.h`.

### Python Studio UI, Security & Supply-Chain Hygiene (`n3k0vc/`, `bin/n3k0vc-ctl`, `install-linux.sh`, `.github/workflows/build.yml`)
- **Fixed Full-Backup Restore Default-Mic Key (`n3k0vc/main_window.py`):** Corrected `"default_mic"` → `"set_default_mic"` in `_import_full_backup()` so restoring backups accurately syncs the live default-mic setting.
- **Non-Blocking Persona Voice Imports (`n3k0vc/rvc_tab.py`):** Moved `shutil.copy2` for drag-and-drop and Import `.onnx` onto `audio.AsyncWorker` with atomic `.part` rename and clean shutdown tracking, validated `_restore_persona_profile()` inputs with `_safe_finite_float`, and wrapped per-file `stat()` calls after `.glob()` in `rvc_tab.py` and `test_lab.py` against TOCTOU deletions.
- **Private `$XDG_RUNTIME_DIR` IPC Socket & Signed SHA-256 Release Verification (`n3k0vc/integrations.py`, `bin/n3k0vc-ctl`, `install-linux.sh`, `.github/workflows/build.yml`):** Prefer owner-only mode `0700` `$XDG_RUNTIME_DIR` over `/tmp` for the POSIX Unix IPC socket (preventing `/tmp` pre-creation DoS); publish `.sha256` checksum files alongside Linux and Windows release artifacts and verify `n3k0-voice-changer-linux.tar.gz.sha256` in `install-linux.sh` before extraction.

### Test Suite Architecture & New Regression Coverage (`tests/unit_test.py`)
- **Fast vs. Qt Test Split (`--fast` / `--qt`):** Moved the compiled C CLAP host harness into `EngineCLITests` so `tests/unit_test.py --fast` exercises config, audio, C DSP, `RtRing`, FAISS, CLAP ABI, and RVC runtime in ~2–3 s without spinning up Qt.
- **New Regression Tests:** Added offline + async-completion GTCRN toggle zero-gap tests, mocked live `_import_full_backup` `"set_default_mic"` test, extended CLAP C host tests (`hdr->time`, zero-filled early returns, single-channel NaN, odd `frames_count`), synthetic ONNX RVC runtime load/infer/reset harness, `producer_drops`, TOCTOU `stat()`, bad `persona_profiles`, `--mon == --out` / `--set-at` live warnings, and `$XDG_RUNTIME_DIR` IPC socket tests.

## 3.0.3 (2026-12-22)

Eliminates double-voice / mixed-audio conditions on Linux PipeWire (duplicate engine writers, stray sink streams, PipeWire AEC monitor fallback, and non-isolated smoke tests) and resolves every verified finding from a full three-domain audit across C/C++, Python Qt UI, and packaging/CI.

### Double-Voice & PipeWire Graph Hardening (`n3k0vc/audio.py`, `n3k0vc/main_window.py`, `src/linux_audio.h`, `voicechanger_engine.c`)
- **Single-Writer Virtual Sink Guard & Stray-Stream Evacuator:** `start()` and live graph monitoring (`inspect_virtual_graph()`) now detect if another N3K0 engine instance is already writing to `N3K0_VoiceChanger_Sink` (refusing to stack a second writer instead of mixing two voices) and automatically evacuate stray third-party playback streams accidentally routed to the internal virtual sink back to a real output sink.
- **Native PipeWire PID & Per-Prefix Isolation:** native PipeWire streams now publish `application.process.id` (`getpid()`) and respect `N3K0_VIRTUAL_PREFIX` for node names, `ECHO_CONF_PATH`, and `VirtualMic` priority, while `ALL_VIRTUAL_NAMES` always guards default `N3K0_VoiceChanger_*` nodes alongside prefixed test nodes. `VirtualMic.owned` ensures a secondary instance never detaches another instance's live virtual mic clients on shutdown.
- **Hardened Mono PipeWire WebRTC Echo Cancellation:** upgraded `echo-cancel.conf` to `audio.channels = 1` (`MONO`, −75.5 dB echo tail at half the CPU), pinned `target.object` on `sink.props` to the selected real output sink (with real-sink fallback when the default sink is virtual), added `node.dont-fallback = true` on capture & monitor streams, set `priority.session = 0` / `priority.driver = 0` on the AEC source, and waited for old node teardown on restarts.
- **Reliable Feedback Loop Recovery (`_pw_relink_capture`, `ensure_no_feedback`):** falls back to `pw-link` whenever `node.dont-reconnect = true` causes `pactl move-source-output` to return `EINVAL`, links all stereo mic ports into mono capture nodes, verifies `pw-link -d` exit codes, and routes engine capture to `ECHO_MIC` when AEC is active while keeping `{ECHO_MIC}_Cap` pinned to the real microphone.

### C/C++ Engine, Ring Buffer, RVC & CLAP Fixes (`src/*.h`, `voicechanger_engine.c`, `neural_polish.h`, `plugins/clap/n3k0_clap.c`)
- **Fixed PipeWire → PulseAudio Async Fallback Poisoning (`src/linux_audio.h`):** cleared `fatal_err`, `err_msg`, `wake_fd`, and rings when `la_open_pipewire()` fails so `la_open_pulse_async()` fallback starts cleanly instead of dying on block 1.
- **Fixed SPSC Ring Safety & Underrun Clicklessness (`src/rt_ring.h`, `voicechanger_engine.c`):** added consumer-only `rt_ring_consumer_discard()` for Windows WASAPI monitor overrun shedding (eliminating cross-thread `write_pos` mutation) and removed the `avail == 1` underrun cliff so 1-sample underruns fade out smoothly.
- **Fixed PipeWire Quantum Tracking, PA `tlength` Shrink & Stream Watchdog (`src/linux_audio.h`):** tracked actual capture quantum (`cap_quantum`), enforced a minimum `pa_want_tlength` floor with debounced shrink retries, and detected stalled `PAUSED` / `ERROR` output streams.
- **Fixed DSP Thread Priority & Clean Reset (`voicechanger_engine.c`, `src/gtcrn_denoise.h`, `neural_polish.h`, `plugins/clap/n3k0_clap.c`):** initialized DSP state before opening live audio, applied RTKit boost only to the DSP thread (resetting nice=0 on ONNX loader threads), added `np_reset_state()` and full SVF/GTCRN/NP clears in `engine_reset_dsp()` with atomic `gtcrn.available` guards, fixed ARM64 seqlock acquire/release fences in `src/n3k0_dsp.c`, refreshed `reported_lat` in CLAP `plug_reset()`, and cancelled stale RVC loads via `ctrl_gen`.
- **Engine Self-Capture CLI Guard (`voicechanger_engine.c`):** refuses `--in == --out`, `--in == <out>.monitor`, and sanitized `N3K0_VIRTUAL_PREFIX` self-capture before opening audio.

### Python UI, Threading, Tests, Packaging & CI (`n3k0vc/`, `app.py`, `tests/`, `CMakeLists.txt`, `.github/workflows/build.yml`, `packaging/`)
- **Eliminated `~QThread()` `SIGABRT` Risk (`n3k0vc/audio.py`, `n3k0vc/rvc_tab.py`):** replaced `QThread` subclassing in `AsyncWorker` and `BaseModelDownloader` with `QObject` + daemon `threading.Thread` so stalled OS/network calls that outlive shutdown join timeouts never abort process exit.
- **Fixed Lifecycle, HUD, Controls & Windows Shutdown (`n3k0vc/main_window.py`, `n3k0vc/widgets.py`, `n3k0vc/charts.py`, `n3k0vc/dialogs.py`, `n3k0vc/workspaces/test_lab.py`, `app.py`):** closed `EchoCancel` when `stop()` cancels an in-flight `restart()`, deduplicated `_poll_connected_apps()` with stale-PID guards, handled unplugged `prev_default_source` in `_apply_default_mic(False)`, synced `MiniHUDWindow` close button & `PitchGraph` reduced-motion timer intervals, preserved `[A/B ready]` pairing on `audition-*` takes, normalized OSC float/bool `mode` & case-insensitive `toggle` commands, zeroed stopped `_status_dict()` telemetry, fixed Win32 hotkey HWND cleanup & `commitDataRequest` session-end shutdown, used live `virtual_mic_display_name()` in Setup Wizard Step 3, and avoided fixed-name seek temp-file collisions.
- **Hardened Smoke Tests, Packaging & CI:** isolated `tests/gui_smoke_test.py` with strict dummy-mic readiness checks, `PR_SET_PDEATHSIG`, and pre-spawn PID snapshotting; added `N3K0_BUILD_ENGINE` CMake option (OFF on macOS); required release attach steps in `build.yml` to fail if missing and smoke-tested `n3k0vc-ctl.exe status`; hardened `n3k0vc.iss`, `PKGBUILD`, WinGet, Scoop, `install-linux.sh`, and docs; added 10+ new C & Python regression tests.

## 3.0.2 (2026-12-22)

Eliminates permanent audio latency drift after high PC load spikes on Linux (and hardens Windows WASAPI & RVC Persona recovery) with a zero-dependency native PipeWire backend, RTKit/MMCSS thread priority elevation, and unified self-healing lock-free audio rings.

### Root Cause Fixed
- Previously on Linux, blocking `libpulse-simple` (`pa_simple_read` / `pa_simple_write`) with default `maxlength = -1` allowed `pipewire-pulse` to accumulate hundreds of milliseconds of capture backlog during CPU/GPU stalls *and* permanently inflate playback `tlength` on underruns. Once PC load dropped, the 1:1 read/write loop ran at exact real-time (`48 kHz = 48 kHz`), trapping the accumulated delay forever (`6 ms → 346 ms → 777 ms+`).

### Native PipeWire, RTKit, Self-Healing Rings & Windows/RVC Upgrades
- **Native `libpipewire-0.3` Linux Audio Backend (`src/linux_audio.h`, `voicechanger_engine.c`):**
  - Dynamically loads `libpipewire-0.3.so.0` via `dlopen` (zero `-devel` headers; `./build.sh` remains `gcc`-only) running capture, virtual output, and on-demand monitor streams inside PipeWire's real-time `SCHED_RR`/`SCHED_FIFO` audio graph (`PW_STREAM_FLAG_RT_PROCESS`, zero-copy `memfd`, bypassing `pipewire-pulse` completely).
  - Sets `node.dont-reconnect = true` and `node.dont-fallback = true` so missing or unplugged devices never silently redirect capture or output, adapts dynamically to live PipeWire graph quanta, and wakes the DSP thread lock-free via `eventfd`.
  - Automatically falls back to an **async `libpulse.so.0` (`pa_threaded_mainloop` + `pa_stream`)** backend on non-PipeWire systems, draining capture packets into bounded rings and automatically shrinking server-inflated `tlength` via `pa_stream_set_buffer_attr()`.
- **Real-Time / High-Priority DSP Scheduling (`src/linux_audio.h`, `voicechanger_engine.c`):**
  - **Linux:** Elevates the DSP processing thread to **`nice -15`** via D-Bus `org.freedesktop.RealtimeKit1.MakeThreadHighPriority` (`dlopen("libdbus-1.so.3")`, zero root privileges required) so games and shader compiles don't starve voice processing.
  - **Windows:** Boosts the WASAPI DSP loop thread to **MMCSS `"Pro Audio"`** via `avrt.dll` (`AvSetMmThreadCharacteristicsW`).
- **Unified Self-Healing Lock-Free SPSC Rings (`src/rt_ring.h`, `voicechanger_engine.c`):**
  - Shared across Linux (PipeWire + PulseAudio Async) and Windows (WASAPI capture, playback, AEC ref, and now 100% lock-free WASAPI monitor callback!).
  - Capture consumer sheds post-stall backlog immediately (inaudible silence-opportunistic tightening when gate closed; 4 ms Hann crossfade splice mid-speech).
  - Playback & Monitor consumers combine pitch-imperceptible ASRC (`±0.2%`) for crystal drift with instant silence-opportunistic snapping (`< -45 dBFS`) or 6 ms Hann crossfade splicing on sustained post-stall excess, plus soft 4 ms fade-out/in on underruns.
- **RVC v2 Persona Sticky-Latency Trim (`src/rvc_engine.h`):** Trims excess `r->out_ring` backlog back to `chunk48` (instant in silence or 6 ms Hann splice mid-speech) if 2 consecutive chunks finish above `chunk48 + 512`, preventing `+160–240 ms` sticky drift after GPU/CPU spikes.
- **Honest Live Measured Latency & `xrun` Telemetry (`voicechanger_engine.c`):** `METER lat=` now incorporates live smoothed I/O ring fill instead of a static constant and reports cumulative `xrun=` recoveries/underruns.
- **Verification (`tests/unit_test.py`, `tests/gui_smoke_test.py`):** Added a native C `RtRing` stall-recovery regression harness verifying capture/playback recovery, silence snap, Hann splice clicklessness, and underrun fade; verified 0 ms latency drift after 400 ms + 600 ms live stalls on both Native PipeWire and PulseAudio Async.

## 3.0.1 (2026-12-21)

Comprehensive bug-fix & polish release resolving every verified finding from a three-domain adversarial audit of `v3.0.0` across C/C++ DSP/RVC/CLAP, Python Qt Studio UI & integrations, and packaging/scripts/CI.

### C/C++ DSP Engine, RVC v2, `libn3k0dsp` & CLAP 1.2 Plugin
- **Fixed CLAP 1.2 parameter visibility bit (`plugins/clap/n3k0_clap.c`):** `CLAP_PARAM_IS_AUTOMATABLE` was `1u << 2` (`CLAP_PARAM_IS_HIDDEN` in CLAP 1.2!), hiding all 8 plugin parameters in spec-compliant DAWs. Corrected to `1u << 5` and added `CLAP_PARAM_IS_BYPASS (1u << 4)` to `P_BYPASS`.
- **Fixed CLAP cross-thread parameter & latency sync (`plugins/clap/n3k0_clap.c`, `src/n3k0_dsp.c`):** stored parameter values via lock-free atomic IEEE-754 `uint64_t`, applied parameters *before* `n3k0_dsp_reset()` during `activate()` so `clap.latency` is exact immediately, notified hosts dynamically via `request_callback()` → `on_main_thread()` → `clap_host_latency->changed()`, and added a lock-free seqlock (`tel_seq` + atomic `pub_lat`) in `libn3k0dsp`.
- **Made `n3k0_dsp_reset()` truly RT-safe & lean (`src/n3k0_dsp.c`, `voicechanger_engine.c`):** replaced full engine teardown/re-init with an allocation-free, thread-free in-place `engine_reset_dsp()` preserving parameters/smoothers, skipped unused RVC background threads under `N3K0_ENGINE_AS_LIB` (saving 2 threads + ~1 MB RAM per plugin instance), and fixed `n3k0_calc_lat_locked()` to keep denoiser latency accounted when RVC is active.
- **Fixed RVC live async priming, Voice B validation & `OrtStatus*` leaks (`src/rvc_engine.h`):** aligned live 1-chunk pipeline priming (`prime_wait48 = chunk48`) to `rvc_calc_latency_samples()` to eliminate guaranteed silence-to-speech onset underruns; added feature-dim verification, warmup inference, GPU→CPU fallback, and runtime error auto-disable for Dual-Voice Morph `voice2`; fixed 4 `OrtStatus*` leaks on error paths.
- **Fixed Windows WASAPI `WinRing` overflow cap & atomic GTCRN reads (`voicechanger_engine.c`):** raised `max_keep` on `g_in_ring`/`g_aec_ref`/`g_out_ring` to `6144` so overrun recovery logic is reachable, and converted non-atomic `gtcrn.available` reads to `__atomic_load_n(..., __ATOMIC_ACQUIRE)`.
- **Hardened `CMakeLists.txt`:** bumped to `3.0.1` and replaced an uncompilable MSVC branch with an explicit diagnostic guiding Windows builds to MSYS2/MinGW-w64.

### Python Studio UI, Workspaces, Theme Contrast & Integrations
- **Fixed `bin/n3k0vc-ctl` zero-dependency CLI & Windows bundling:** on POSIX, `n3k0vc-ctl` now speaks `AF_UNIX` directly using Python's stdlib (`--help` works before imports, zero `PySide6` required, sub-millisecond latency); on Windows, `n3k0vc.spec` now bundles `n3k0vc-ctl.exe` (`console=True`) right beside `N3K0VoiceChanger.exe`; `install.sh` symlinks `~/.local/bin/n3k0vc-ctl`.
- **Fixed WCAG AA/AAA accent contrast & dark dialog styling (`n3k0vc/design_tokens.py`, `n3k0vc/theme.py`, `n3k0vc/widgets.py`, `n3k0vc/charts.py`):**
  - Added semantic `on_accent` token (`#000000` on High-Contrast AAA achieving 6.86:1–9.32:1, luminance-adaptive on Custom) and deepened primary accent gradient stops across Midnight, OLED, Abyss, and Daylight so every built-in theme passes WCAG AA (`>= 4.5:1`) across the full gradient.
  - Styled `QDialog`, `QMessageBox`, `QInputDialog` (`p.bg_top`), solid `#MiniHUD`, `#Value:disabled`, and compact `#IconBtn`/`#Hud*` buttons (eliminating icon clipping on Undo/Redo/Delete/Refresh/HUD buttons).
  - Added crisp accent borders to Daylight light-mode chart markers and proportional box sizing + elision on `SignalChainStrip` so all 8 stage labels fit cleanly without clipping.
- **Fixed waveform scrubbing, recording races & workspace edge cases (`n3k0vc/main_window.py`, `n3k0vc/workspaces/`, `n3k0vc/rvc_tab.py`):**
  - Connected `WaveformPlayer.seekRequested` to real click-to-seek playback (stdlib `wave` temp slice with automatic cleanup on stop/end).
  - Isolated active recording paths (`_active_rec_path`) from Take History clicks so browsing takes mid-recording never loses recorded WAVs; guarded offline file runner in demo mode.
  - Fixed Compact Mode shrinking cleanly from any workspace, fixed `PitchGraph` target drag routing in Persona Auto-Pitch, fixed `.n3k0profile` restore applying live HTTP/OSC/tray/hotkeys/HUD/engine options cleanly, fixed hotplug reconnect retries on preparation failures, and prevented `CoachWorkspace` from starting while stopped.
  - Fixed `PersonaTab` drag-and-drop directory guard, disarming when ContentVec/voice prerequisites vanish, `|` delimiter check on Voice B, and live Auto-Pitch description updates.
- **Hardened IPC, OBS Overlay & Config (`n3k0vc/integrations.py`, `n3k0vc/config.py`):** per-user IPC server name (`N3K0_IPC_NAME` override for isolated tests), Windows named-pipe short-read drain loop, OBS `/overlay` muted & disconnected indicators, aligned default `Ctrl+Alt+Space` global hotkey, and `app_profiles` string-only sanitization preventing `NaN` save crashes.

### Packaging, Scripts, Calibration & Automated Tests
- **Fixed packaging metadata & manifests (`packaging/`, `launch.sh`, `installer/n3k0vc.iss`):** corrected `GPL-3.0-or-later` license across AUR `PKGBUILD`, WinGet, and Scoop; bumped all manifests & Inno Setup to `3.0.1`; updated `PKGBUILD` to use Arch's system `onnxruntime` optdepend; added `LICENSE` + `n3k0vc-ctl` symlinks and runtime checks to Flatpak & AppImage templates; added explicit `die` guards and full `PySide6` module verification in `launch.sh`.
- **Upgraded CI & Test Suites (`.github/workflows/`, `tests/`, `calibration/`):**
  - Linux CI now verifies `CMakeLists.txt` build; Windows CI compiles `N3K0VoiceChanger.clap` with `-Werror` and smoke-tests bundled `n3k0vc-ctl.exe --help`; release logs emit SHA-256 checksums for all artifacts.
  - Replaced hollow FAISS check with a real compiled C harness testing `rvc_load_faiss_index()` on valid `IxF2`/`IxFI`/`IwFl` and truncated/corrupt binaries; upgraded CLAP test to a full C host exercising `activate`, `clap.params` flags, `clap.latency`, `process()`, dynamic latency callback, and `reset()`; asserted real `"Neural Denoiser ready"` (+1304 samples) & `"Neural Polish ready"` execution; added UI/IPC/CLI/WCAG regression tests (46 unit tests + offline + adaptation + live PipeWire smoke tests).
  - Broke circular import in `calibration/calibration_configs.py`, added v3.0 `release30` preset set, and guarded missing `recordings` dir / short clips.

## 3.0.0 (2026-12-21)

The largest update in N3K0 Voice Changer history — a complete **6-Workspace Studio UI overhaul**, **HNM-PSOLA v2 + SIMD Split-Radix FFT**, **bundled GTCRN Neural Studio Denoiser**, **RVC v2 Persona upgrades (bundled SwiftF0, native FAISS `.index`, Dual-Voice Morph)**, **Voice Coach**, **Test & Audition Lab**, **OBS / VRChat OSC / CLI integrations**, and a **native CLAP 1.2 DAW plugin**, hardened by a comprehensive three-domain audit across C/C++, Python Qt UI, and packaging/CI.

### Pure-DSP & Neural Engine (`voicechanger_engine.c`, `src/*.h`, `src/n3k0_dsp.*`, `neural_polish.h`)
- **HNM-PSOLA v2 (`src/psola.h`):** continuous Harmonic + Noise separation inside pitch-synchronous two-period grains (`hnm` blend `0..1`), improving speech naturalness (**+0.022 to +0.085 UTMOS** across feminine & masculine modes) while eliminating metallic buzzing on voiced/unvoiced mixtures.
- **SIMD-friendly Split-Radix FFT (`src/dsp_math.h`):** replaced naive radix-2 butterflies with cache-friendly real/complex split-radix FFTs across STFT source-filter, Bark denoiser, and True-Envelope Cepstral stages — slashing pure-DSP CPU load by **26–29%** (`~1.5%` speech, `~3.7%` singing) and tightening latency to **≈85 ms** speech / **≈37 ms** singing.
- **Bundled GTCRN Neural Studio Denoiser (`src/gtcrn_denoise.h`, `assets/models/gtcrn_simple.onnx`):** 524 KB streaming neural speech enhancer with linear-phase 48↔16 kHz FIR decimation/interpolation and HF-preserving residual recombination (`27 ms` algorithmic latency, non-blocking async background load, `isfinite()` cache guards). Improves mechanical-keyboard + fan noise UTMOS by **+0.346 over Bark (+0.965 over raw)** and boosts gender classification `P(f)` by **+0.076**.
- **RVC v2 Persona Engine v3 (`src/rvc_engine.h`, `assets/models/swiftf0.onnx`):**
  - **Bundled SwiftF0 neural pitch** (`132 KB`, `2.4 ms` CPU) replaces Viterbi fallback out of the box when optional `fcpe.onnx` isn't downloaded.
  - **Native pure-C FAISS `.index` parser** (`IndexFlatL2` `IxF2`, `IndexFlatIP` `IxFI`, and `IndexIVFFlat` `IwFl` with 64-bit overflow-checked `fseeko`/`_fseeki64` skipping) alongside `.npy` feature indices.
  - **Real-time Dual-Voice Persona Morphing (`rvc_voice2` + `rvc_morph`):** blends two RVC v2 ONNX models live with automatic input/random-channel introspection and NaN-safe crossfade.
- **Engine reliability & telemetry:** added click-free virtual mic **`mute`**, live **32-band Bark pre/post FFT spectrum** streaming (on-demand only when Voice Studio is visible), truly atomic `batch` parameter commits under a single `g_lock`, Win32 auto-reset `Event` wakeups in `WinRing` (zero lost wakeups), Dekker atomic guards on `WavRec`, and full per-instance reentrancy (`N3K0_ENGINE_AS_LIB`) powering `libn3k0dsp` and the CLAP plugin.

### Native CLAP 1.2 Plugin & Build System (`plugins/clap/n3k0_clap.c`, `src/n3k0_dsp.{h,c}`, `CMakeLists.txt`)
- Added **reentrant C DSP library (`libn3k0dsp`)** with `n3k0_dsp_reset()`, accurate total latency reporting, and real RMS telemetry.
- Added **native CLAP 1.2 audio plugin (`N3K0VoiceChanger.clap`)** exposing 8 DAW-automatable parameters (`voice_mode`, `formant`, `pitch_mode`, `target_hz`, `pitch_st`, `denoise`, `wet`, `bypass`), latency extension, and stereo/mono audio ports.
- Added unified `CMakeLists.txt` (GCC/Clang & MSVC guards) while preserving zero-dependency `./build.sh` and `./build_win.sh`.

### 6-Workspace Studio UI & 6 Themes (`n3k0vc/`)
- **Studio Shell & Navigation (`n3k0vc/main_window.py`, `n3k0vc/workspaces/`):** slim left icon rail (**Stage · Studio · Persona · Coach · Test Lab · System**), persistent top command bar (`Pure DSP | Hybrid | Persona`, `♀ | ♂`, `Monitor`, `A/B Bypass`, `Mute`, `HUD`, `Compact`), persistent bottom meter strip with draggable noise-gate threshold + `Undo`/`Redo` (`QUndoStack`), and **Simple Mode**.
- **6 WCAG-Verified Themes (`n3k0vc/design_tokens.py`, `n3k0vc/theme.py`, `n3k0vc/icons.py`):** *Midnight Studio*, *Deep Abyss*, *Studio Daylight* (light theme), *Pure OLED*, *High Contrast AAA*, and *Custom Accent Picker*, with full `rgba(...)` parsing in `T.qc()`, alpha-composited WCAG AA/AAA contrast verification, HiDPI vector SVG icons, and *Reduced Motion*.
- **Pro Visualizers (`n3k0vc/charts.py`):** Live Pitch Graph with 5s/10s/30s spans & draggable target line, **Parametric EQ Canvas + Live 32-Band Bark FFT**, **2D `F1 × F2` Vowel Space** with Peterson-Barney centroids, **`H1*−H2*` Vocal Weight Meter**, **Clickable Signal Chain Strip**, and dual **WaveformPlayer** with live playback playhead.
- **New Workspaces & Dialogs (`n3k0vc/workspaces/`, `n3k0vc/dialogs.py`):**
  - **Voice Coach:** guided pitch-corridor & vowel-resonance training with session timer, in-zone percentage tracking, and saved session history.
  - **Test & Audition Lab:** sample-aligned Original/Changed capture, Take History Bank, **Re-Audition Dry Take** instant offline re-processing with saved speaker profile, and drag-and-drop audio file processing.
  - **First-Run Setup Wizard**, **Guided 2-Phase Calibration Dialog** with live vowel-cluster lock rings, **Diagnostics Report Exporter**, **Floating Click-Through Mini-HUD**, **Connected-Apps Badge**, and **Hotplug Auto-Reconnect**.
- **Presets & Sharing (`n3k0vc/config.py`):** compact **Discord Share Codes (`n3k0://preset/...`)** with 64 KB decompression bomb guard, full **`.n3k0profile`** backup/restore (stripping machine-local paths and mutating state cleanly in place), and per-Persona voice profiles with automatic sibling `.index`/`.npy` pairing.

### Integrations, CLI & Packaging (`n3k0vc/integrations.py`, `bin/n3k0vc-ctl`, `packaging/`)
- **`n3k0vc-ctl` CLI & `LocalIPCServer`:** local Unix/named-pipe IPC controller for Linux Wayland compositor hotkeys, shell macros, and Stream Deck.
- **CSRF-Hardened Local HTTP REST API & OBS Overlay:** loopback-only `127.0.0.1` server serving `/status`, `/overlay` (transparent OBS Browser Source), and `/cmd` (blocking cross-origin `Origin`/`Sec-Fetch-Site` CSRF and payloads >4 KB, backed by thread-safe GUI-thread status snapshots).
- **VRChat UDP OSC Listener:** receives `/n3k0/*` and `/avatar/change` messages cleanly with hardened bounds-checked OSC packet parsing.
- **Packaging & CI:** added AUR `PKGBUILD`, Flatpak manifest, AppImage builder, WinGet & Scoop manifests; hardened Linux/Windows GitHub Actions to assert bundled `flashsr.onnx`, `gtcrn_simple.onnx`, `swiftf0.onnx`, and real GTCRN `"Neural Denoiser ready"` execution; expanded `tests/unit_test.py` (45 tests including CLAP `ctypes` load, HTTP CSRF/size guards, WCAG contrast, share-code zip-bomb guard, and offscreen Qt tests).

## 2.0.1 (2026-12-20)

Comprehensive bug-fix release resolving every verified finding from a three-domain audit of `v2.0.0` across the C/C++ audio engine, Linux/Windows audio routing, Qt GUI, and CI/packaging.

### Critical & High Fixes — Audio Routing & Lifecycle (`n3k0vc/audio.py`, `n3k0vc/main_window.py`)
- **Fixed Linux virtual mic & PipeWire AEC dying immediately after start (Critical):** `PR_SET_PDEATHSIG` binds to the spawning OS thread, so spawning `pw-loopback` / `pipewire -c echo-cancel.conf` inside short-lived `AsyncWorker` threads caused the kernel to send `SIGTERM` as soon as the worker finished. Routed daemon children through a persistent `spawn_daemon_child()` thread so virtual mic and echo cancellation stay alive for the full app lifetime while still cleaning up on crash.
- **Fixed Windows `WIN_VIRTUAL_SINKS` false-positive device hiding:** narrowed matching hints (`"cable input"`, `"virtual speaker"`, `"virtual drivers"`, `"virtual audio driver"`) so third-party gaming headsets (Oculus, SteelSeries Sonar) are never hidden or mistaken for the virtual cable.
- **Fixed `EchoCancel` async close race:** added monotonic generation tokens (`close(expected_gen=...)`) so an in-flight stop/restart teardown can never kill a freshly started `EchoCancel` instance.
- **Fixed Windows playback stop & auto-reset:** replaced blocking `winsound` playback with stoppable async playback (`SND_NODEFAULT`) plus WAV-duration timer reset; filtered pending delayed-unlinks in `play_sample()` fallback.
- **Fixed live recording vs. offline file-processing races & orphan files:** disabled live recording while processing an audio file, staged wet/dry WAVs inside a temporary directory before atomic rename, switched simultaneous wet+dry recording to atomic `record_pair <wet>|<dry>`, and removed dead `rec_proc`.
- **Hardened `shutdown()` & async workers:** serialized `quitting` checks under `_file_proc_lock`, attached Windows Job Object to offline engine runs, closed pending update HTTP responses on exit, and detached uninterruptible downloader/worker threads if `wait()` times out.

### Engine & Neural Fixes (`voicechanger_engine.c`, `src/*.h`, `neural_polish.h`, `aec_win.cpp`)
- **Fixed `NeuralPolish` stale-state leak across toggles & RVC switches:** added `dirty_state` tracking so `ON -> OFF -> ON` and `DSP -> RVC -> DSP` transitions always clear delayed buffers and discard stale async completions.
- **Fixed A/B `bypass=1` when FlashSR is enabled:** moved bypass blend after `np_process()` + `np_dry_delay` so bypass outputs 100% unprocessed dry audio.
- **Fixed RVC streaming harvest, warmup, hot-swap & auto-pitch:** harvested `job_ready` per 256-sample block (preventing jitter dropouts), added ContentVec warmup + FCPE GPU→CPU fallback warmup, fixed `rvc_ctrl_loop` `loading` / `ready` / `load_gen` hot-swap races, initialized RVC before FlashSR in `--offline` mode, unfroze pitch tracking when `rvc_enable && rvc_auto_pitch`, and handled `sw_phase == 1` under full RVC.
- **Fixed Windows WASAPI underrun cushion & ORT DLL loading:** raised output & monitor ring prefill to 3 blocks (`768` samples), normalized Windows ORT DLL paths via `GetFullPathNameW` + `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`, and fixed `ort_shared.h` `OrtEnv` ref-count re-initialization after a failed load.
- **Fixed deep-masculine source-filter cepstrum aliasing & denoiser mid-speech seeding:** used PSOLA's exact `gci_step` output F0 below `98 Hz` in `src/source_filter.h`, only seeded `denoise.h` `noise_psd` on ambient frames, fell back to input audio if `aec_win.cpp` `ProcessStream()` returns non-zero, and finalized WAV headers on disk-full write errors.

### UI, Config, Scripts & CI (`n3k0vc/`, `launch.sh`, `.github/workflows/`, `calibration/`, `tests/`)
- **Fixed Compact mini-mode actual width shrink** (hiding title text, shortening bypass pill, deferring resize after layout activation, persisting `full_width`), `Toggle` Spacebar focus stealing (`NoFocus`), `_import_preset_json()` atomic validation before state mutation, `PersonaTab` CLI-load / disarm signal sync / `|` path guard, audio option toggles preserving unplugged saved devices, and `AutoRefreshComboBox` refresh in `"error"` state.
- **Hardened `config.py`:** added `_safe_finite_float()` catching huge-int `OverflowError` / `NaN` / `Inf`, rejected `bool` `config_version`, sanitized `mode_profiles` entries on load, and enforced `allow_nan=False` on `save()`.
- **Fixed scripts, calibration & CI:** prepended user/Homebrew `PATH` dirs and added broken-venv self-healing in `launch.sh`; fixed `bash -n` multi-file invocation in CI workflows, added pipelined FlashSR smoke test on Linux and `$PSNativeCommandUseErrorActionPreference = $true` on Windows; fixed calibration filename sanitization, empty-percentile guards, cross-platform binary paths, and `release20` preset set; expanded `tests/unit_test.py`, `tests/offline_test.py`, `tests/adaptation_test.py`, and `tests/gui_smoke_test.py` with regression coverage for every fix.

## 2.0.0 (2026-12-20)

Major **v2.0.0** release: modularized C engine with substantial **Pure-DSP quality & noise-resilience upgrades**, an optional **Persona / Neural Mode (RVC v2 ONNX)** in its own dedicated tab with native GPU acceleration (DirectML / CUDA / MIGraphX / ROCm + CPU fallback), non-blocking async UI/UX overhaul, and a full three-domain audit pass across C/C++, Python GUI, and CI/packaging.

### Pure-DSP Engine Upgrades (`voicechanger_engine.c`, `src/*.h`, `aec_win.cpp`, `neural_polish.h`)
- **Modularized C architecture:** split monolithic `voicechanger_engine.c` into clean, single-responsibility headers under `src/` (`denoise.h`, `trackers.h`, `source_filter.h`, `cepstral.h`, `psola.h`, `ort_shared.h`, `rvc_engine.h`).
- **24-band Bark pre-PSOLA denoiser (`src/denoise.h`):** Gerkmann-Hendriks SPP + Ephraim-Malah MMSE-LSA noise suppressor (`48 kHz, N=512, hop=256`, `<0.3%` CPU, `0 ms` when off, `+5.33 ms` when enabled, perceptually linear `pow(gain_sm, strength)` scaling). Improves noisy-mic UTMOS by **+0.56 to +0.74** (`+14/+20 dB` fan noise) and stabilizes pitch tracking in noisy rooms.
- **16-tap Blackman-sinc + bidirectional interpolated TD-PSOLA (`src/psola.h`):** upgraded from 8-tap to 16-tap 4-tier anti-aliasing, added auto-polarity GCI onset pitch marking (`skew_ema`), bidirectional interpolation for both upward and downward pitch ratios (`rho > 1.02 || rho < 0.98`), and lowered the masculine low-F0 floor cushion (`78 → 70 Hz`).
- **Fixed negative-quefrency H1 mirror bug (`src/source_filter.h`, `src/cepstral.h`):** capped `qhi` at `N/2 - 1` so `94–125 Hz` voices no longer misplace H1 into the negative-quefrency mirror, and fixed pre-shift `f1/f2` H1*–H2* correction in `cepstral.h`.
- **Softer dynamics, latency tightening & platform polish:**
  - Softened preset compression (`0.25 / 0.28 / 0.32`, v5 config migration preserves custom values) and added a `±1.5 dB` leveller deadband.
  - Added opt-in **Zero-PSOLA bypass** (`auto_cep`) when pitch shift ≈ 0 (−50 ms latency, `+0.10` UTMOS on in-range voices).
  - Exact dry/wet delay alignment for FlashSR (`np_dry_delay`), `PIPEWIRE_LATENCY=256/48000` + tightened `pa_buffer_attr` (`−5 ms` Linux), 512-sample WASAPI output ring prefill (eliminates 480-vs-256 beat underruns on Windows), lock-free-idle simultaneous wet+dry `WavRec`, and zero-allocation fixed ring buffers + `try/catch` guards in `aec_win.cpp`.
- **Pure-DSP Benchmarks (`v1.9.7 → v2.0.0`):**
  - LibriSpeech M→F (12M): Med `P(f) 0.836 → 0.860`, **UTMOS `3.280 → 3.404` (`+0.124`)**; Str `P(f) 0.964 → 0.971`, **UTMOS `3.211 → 3.297` (`+0.086`)**.
  - LibriSpeech F→M (12F): Med **UTMOS `3.409 → 3.468` (`+0.059`)**; Str **UTMOS `3.357 → 3.399` (`+0.042`)**.
  - Reference speech Masculine Light/Med/Str: **UTMOS `3.006 → 3.105` (`+0.099`)**, **`2.949 → 3.026` (`+0.077`)**, **`2.992 → 3.014` (`+0.022`)**, `P(m) = 0.993–0.995`.
  - Reference speech Feminine Med (`denoise=0.5`): `P(f) 0.939 → 0.954`, **UTMOS `3.369`** (`auto_cep=1`: **`3.431`**, `+0.103`).

### Optional Persona / Neural Mode — RVC v2 ONNX (`src/ort_shared.h`, `src/rvc_engine.h`, `n3k0vc/rvc_tab.py`)
- **Dedicated separate *Persona / Neural* tab** with an unmistakable notice that Persona models replace vocal timbre and **will NOT sound like your own voice**.
- **Native pure-C RVC v2 ONNX inference:** dynamically discovers tensor names/shapes for `ContentVec` (768/256-d), optional `FCPE` pitch (`fcpe.onnx`, with lag-compensated Viterbi fallback), any standard RVC v2 `.onnx` generator (`32 / 40 / 48 kHz` auto-detected), and optional `.npy` float32/float16 feature index (4× unrolled cosine top-8 retrieval).
- **Cross-platform GPU acceleration (`src/ort_shared.h`):** single ref-counted ORT loader probing **Windows DirectML** (AMD/NVIDIA/Intel — bundled in Windows release via `Microsoft.ML.OnnxRuntime.DirectML 1.24.4` + `DirectML 1.15.4`), **CUDA**, **MIGraphX**, and **ROCm**, with automatic CPU fallback on session/warmup failure.
- **Calibrated & optimized streaming pipeline:** non-blocking persistent async control thread, `fcpe_thr=0.05`, `+1` frame FCPE-to-ContentVec alignment, `+600` sample ContentVec CNN offset, rolling phase-coherent flow noise (`rnd=0.30`), precomputed active-slice 16-tap polyphase resamplers (40k/32k→48k), non-lookahead `chunk_rms` envelope matching, clickless DSP↔RVC crossfade, and 1-click MIT base-model downloader + Unload RAM button.
- **RVC v2 Benchmarks (calibrated vs. initial C prototype, pure 8-core desktop CPU):** `160 ms` chunk **`P(f) = 0.982`** (LibriSpeech `0.992`), **UTMOS `2.704 → 2.843` (`+0.139`, low register: `3.11`)**, **`F0-r = 0.606 → 0.916` (`+0.310`!)**, chunk compute **`~95 ms → 73.3 ms`**; `80 ms` chunk **UTMOS `+0.215`**; Viterbi fallback **UTMOS `1.989 → 2.593` (`+0.604`!)**.

### UI / UX, Reliability & CI (`n3k0vc/`, `.github/workflows/`, `tests/`)
- **Serialized non-blocking async lifecycle:** PipeWire/WASAPI start, stop, restart, and startup virtual-mic probing run off the GUI thread with tracked workers, atomic process detach, and zero stale-signal races.
- **New UI features:** live **ResonanceBar** (`F1 / F2` zone indicator), **Compact mini-mode**, **named custom presets** per voice mode + JSON export/import, simultaneous time-aligned **Original vs. Changed** test recording (with click-to-stop-early & Stop playback toggle), offline **Test audio file…** processor (with stdlib 16/24/32-bit float WAV fallback & companion original playback), **Virtual-Audio-Driver** Windows support alongside VB-Cable, Windows in-game **Global Hotkeys** (`Ctrl+Alt+B / M / Space` with `MOD_NOREPEAT`), and a semver GitHub release **Update checker**.
- **Theme & polish fixes:** replaced hardcoded purple hexes across custom widgets with mode-aware theme tokens (`WELL`, `TRACK`, `POPUP`, `PRESSED`), stopped idle widget paint timers when hidden/stopped, added keyboard/focus-guarded wheel accessibility on `Slider`/`Segmented`, and hardened Windows DirectML CI packaging (including `msvcp140_1.dll`, frozen GUI `--demo --screenshot` smoke test, and `-Werror` on both Linux and Windows).

## 1.9.7 (2026-12-20)

Clears all remaining verified low-severity findings from the `v1.9.6` audit across DSP anti-aliasing, config hardening, Windows WAV crash resilience, demo-mode purity, and unit tests.

### Engine (`voicechanger_engine.c`)
- **Fixed Tier-1 sinc anti-aliasing divisor (`1.15 → 1.22`):** closes the `(1.15, 1.22]` anti-alias gap covering the default `formant = 1.19` so every anti-aliased tier's cutoff covers its full upper bound.
- **Crash-resilient Windows WAV header (`wav_write_header`):** writes a valid RIFF/WAVE header on `wav_start()` (instead of 44 zero bytes) and patches final sizes on `wav_stop()`, so mid-recording crashes leave a salvageable file.
- **Strict `--set-at` timestamp validation:** replaced `atof` with `strtod` end-pointer and finiteness checks so malformed timestamps (e.g. `abc:formant=1.2`) warn and are ignored rather than firing at `t = 0`.

### UI & Config (`n3k0vc/`)
- **Config hardening:** guarded legacy `v2` `"crossover"` migration against non-numeric/non-finite values in `config.py`, and guarded `mode_profiles` preset lookups with `isinstance(..., str)` in `main_window.py` to prevent crashes or half-switched voice modes on corrupted config files.
- **Hermetic demo mode:** skipped `audio.default_device()` calls in `_refresh_devices()` when `demo=True`, restoring the "no audio devices touched" contract and making the `--screenshot` / headless CI path hermetic on hosts with PipeWire.
- **Truthful recording label:** `_rec_tick()` only displays `"Saved <file>"` when the recording file actually exists on disk, otherwise displaying `"Recording failed – no audio was saved"`.

### Tests (`tests/unit_test.py`)
- Added unit tests enforcing the sinc tier-coverage invariant (`divs[t] >= upper_boundary[t]`), corrupt legacy `v2` config migration, corrupt `mode_profiles` unhashable preset handling, zero-subprocess demo mode (`pactl`/`default_device`/`list_devices`), malformed `--set-at` timestamps, and missing-file recording label behavior.

## 1.9.6 (2026-12-20)

Implements the agreed polish, DSP anti-aliasing, Windows recording cleanup, and headless Qt UI test coverage from the `v1.9.5` audit.

### Engine (`voicechanger_engine.c`)
- **4th anti-aliasing sinc tier (`F > 1.30`):** added cutoff `1/1.55` to the 8-tap Blackman-sinc interpolation table so high manual formant ratios (`1.30–1.50×`) stay band-limited without aliasing.
- **Documented soft COLA energy compensation:** clarified the `sqrt(Tout/L)` RMS-balancing rationale in code and pinned the `+6 st / 1.19×` RMS ratio with a regression band in `tests/offline_test.py`.

### UI & Platform (`n3k0vc/`)
- **Voice-profile status polish:** when a saved profile is already loaded and live learning is frozen, append `· paused (fixed shift)` / `· paused (singing mode)` / `· paused (adapt off)`; in `Off · singing` mode, display `0.0 st` and `timbre X.XX× (key kept)` instead of a misleading `pitch shift ·` prefix.
- **Windows cancelled-recording cleanup:** `_cancel_recording()` now schedules a delayed `unlink()` (300 ms + 400 ms retry on file-in-use) and flushes pending unlinks after `engine.stop()` so cancelled WAV files do not linger on disk.
- **Resilient error handling & feedback:** caught `OSError` (not just `FileNotFoundError`) in `play_sample()` and `open_folder()`; showed an amber toast in `_apply_default_mic(True)` when the virtual mic is already the system default with no saved previous mic.
- **Cleanup:** removed write-only `self.last_pready` and added an optional `emit` parameter to `Segmented.set_value()`.

### Tests & CI (`tests/`, `.github/workflows/test.yml`)
- Added headless offscreen Qt UI tests in `tests/unit_test.py` (`QT_QPA_PLATFORM=offscreen`) covering real `Segmented` signal wiring, all 12 voice-profile label states, `OSError` handling, default-mic toast behavior, Windows delayed-unlink retry, and clean on-disk `v2` config migration.
- Updated `tests/gui_smoke_test.py` to exercise `Segmented` widgets through their real emit path (`emit=True`).
- Added soft-COLA RMS regression and `F = 1.40` 4th-tier sinc checks to `tests/offline_test.py` and enabled offscreen Qt tests in CI.

## 1.9.5 (2026-12-20)

Clarifies the *Your voice profile* status labels when automatic learning is intentionally paused.

### UI (`n3k0vc/main_window.py`)
- Show **`paused (fixed shift)`** / **`paused (singing mode)`** instead of `learning… 0%` when pitch learning is frozen (`PITCH_FIXED` / `PITCH_OFF`).
- Show **`paused (adapt off)`** instead of `learning… 0/4 vowels` when timbre learning is frozen (`auto_formant` off), and hide the live `vbins/4 vowels` suffix when `adapt` is off.
- Show **`paused`** instead of `relearning…` if both trackers are paused on a reset before the next meter frame.

## 1.9.4 (2026-12-20)

Clears the remaining low-severity findings and nits from the `v1.9.3` re-verification audit.

### Cleanup & fixes
- **Removed last leftover `crossover` senders:** deleted `crossover=` from `calibration/calibration_configs.py` and `calibration/evaluate.py` so calibration runs no longer emit `WARN bad --set`.
- **Dropped vacuous `underflows_a` / `underflows_b` metrics:** removed hard-coded `0u, 0u` fields from `voicechanger_engine.c`'s offline `DONE` line and updated `tests/offline_test.py` (keeping the real `underflows_dry` and `ps_underflows` checks).
- **Hardened calibration scripts:** checked `returncode` and surfaced `stderr` in `calibration/calibrate_timbre.py`; guarded missing `latency_samples=` in `calibration/evaluate.py`; skipped unvoiced/silent recordings cleanly instead of emitting `NaN` JSON in `calibration/analyze_voice.py`.
- **Tests & minor nits:** allowed overriding the optional real-stem path in `tests/adaptation_test.py` via `N3K0_TEST_STEM`; dynamically allocated merged `PULSE_PROP` in `voicechanger_engine.c` (no 1024-byte truncation); split the `_apply_default_mic(True)` amber toast wording for empty vs. virtual current default mic in `n3k0vc/main_window.py`.

## 1.9.3 (2026-12-20)

Fixes verified findings from an external audit of `v1.9.2` and adds continuous CI testing plus hermetic Python unit tests.

### Fixes (`voicechanger_engine.c`, `n3k0vc/`)
- **Fixed `restart()` leaking playback and stale live UI state (Medium):** `MainWindow.restart()` now calls `self._stop_playback()` and `self._set_state("stopped")` (matching `stop()`) instead of assigning `self.state = "stopped"` directly.
- **Closed `ECHO_MIC` gap in `MainWindow.start()` self-capture guard:** refuses `mic == C.ECHO_MIC` on user selection (while intentionally allowing `in_dev = C.ECHO_MIC` internally in `voicechanger_engine.c` when Linux WebRTC echo cancellation is enabled).
- **Merged `PULSE_PROP` instead of overwriting:** appends `node.dont-reconnect=true` when `PULSE_PROP` is already set.
- **Removed dead `crossover` field from engine:** deleted unused `Params.crossover` / `apply_param` branch and stale keys in `tests/offline_test.py` and `tests/adaptation_test.py`.
- **`apply_param()` / `apply_kv()` now reject unknown keys:** prevents `g_dirty` churn on typos and ensures `--set-at` unknown-key `WARN` messages actually fire; added a `WARN` when more than 32 `--set-at` entries are passed.
- **Kept `auto_level` active on flat singing settings:** `cep_frame()` now keeps voicing detection running when `track_voicing` (`p.auto_level`) is enabled.
- **Error-handling & teardown resilience:** added warning toast when `_apply_default_mic(True)` cannot read the current default mic; caught `OSError` (not just `FileNotFoundError`) on `pw-record` launch; wrapped post-`kill()` `wait(timeout=1)` in `EchoCancel.close()`, `VirtualMic.close()`, and `_rec_tick()`; logged a notice when `VirtualMic.ensure()` reuses an unowned existing sink; simplified redundant `active &&` in `cep_frame()` and updated stale RubberBand comments.

### CI & Tests
- Added [`.github/workflows/test.yml`](.github/workflows/test.yml) running strict GCC syntax check, shell `bash -n`, `tests/offline_test.py`, `tests/adaptation_test.py`, and new `tests/unit_test.py` on every push to `main`, PR, and tag.
- Added [`tests/unit_test.py`](tests/unit_test.py) covering legacy `v2` migration, virtual-device sanitization, `ensure_no_feedback()`, `detach_virtual_clients()`, stuck-process teardown resilience, engine self-capture refusal, `--set-at` warnings, and flat `auto_level` voicing tracking.

## 1.9.2 (2026-12-20)

Hardens Linux/PipeWire virtual-mic routing against default-mic feedback loops and prevents crashing VRChat (Proton/Wine/Vivox) when closing the app.

### Feedback-loop prevention (`voicechanger_engine.c`, `n3k0vc/audio.py`, `n3k0vc/main_window.py`, `n3k0vc/config.py`)
- **Pinned PipeWire capture nodes with `node.dont-reconnect = true`:** set via `PULSE_PROP=node.dont-reconnect=true` in `voicechanger_engine.c` (verified passed through `pipewire-pulse` on PipeWire 1.6.12) and directly in `capture.props` / `sink.props` of `EchoCancel` (`libpipewire-module-echo-cancel`), so WirePlumber cannot reroute our own capture streams onto `N3K0_VoiceChanger_Mic` when `"Make it the system default mic while live"` switches the system default source or a USB mic reconnects.
- **Hard guard against self-capture:** both `voicechanger_engine.c` and `MainWindow.start()` refuse to open `N3K0_VoiceChanger_Mic`, `N3K0_VoiceChanger_Sink`, or `N3K0_VoiceChanger_Sink.monitor` (and `CABLE Output` on Windows); `config.load()` clears any stale virtual-device names from `input_device` / `prev_default_source`.
- **Active post-switch verification (`ensure_no_feedback()`):** immediately and 300 ms after setting the system default source to `N3K0_VoiceChanger_Mic`, checks `pactl -f json list source-outputs` and moves any self-capture stream back to the real mic if WirePlumber ever reroutes it.

### VRChat / Proton safe shutdown (`n3k0vc/audio.py`, `n3k0vc/main_window.py`)
- **Seamless stream hand-off before destroying `N3K0_VoiceChanger_Mic` (`detach_virtual_clients()`):** destroying `pw-loopback` while Wine/Proton/Unity/Vivox (VRChat) holds an active capture handle triggers a fatal device-removed crash in VRChat. `shutdown()` now restores the system default mic first (including recovery if left set from an earlier crash), stops the engine and echo-cancel client, moves all active external `source-outputs` off `N3K0_VoiceChanger_Mic` onto the real mic (and any stray `sink-inputs` off `N3K0_VoiceChanger_Sink`), waits `200 ms` for PipeWire to finish relinking, and only then tears down `pw-loopback`.

## 1.9.1 (2026-12-20)

Bug-fix and cleanup release following a full three-domain scan of `v1.9.0` (C/C++ engine & neural pipeline, Python app/UI, and scripts/CI/packaging/docs) across Linux and Windows.

### C/C++ engine & Neural Polish (`voicechanger_engine.c`, `neural_polish.h`, `aec_win.cpp`)
- **Widened cepstral pitch range to `75–700 Hz` with subharmonic disambiguation (HIGH):** `cep_frame()` (and `sf_frame()`) previously stopped at `96–450 Hz`, causing high singing notes (`>450 Hz`) to either octave-drop to `2*T0` or drop out of voicing (disabling H1*–H2*/tilt/breath and risking fricative misclassification). Both now cover `75–700 Hz` and halve `2*T0` peaks when `cep[qb/2] >= 0.70 * cep[qb]`.
- **Fixed soprano lifter cap subharmonic lock:** `cep_frame()`'s `180–700 Hz` cap now halves `2*T0` peaks instead of trusting raw `argmax`, preventing high-note harmonics from leaking into the True-Envelope.
- **Fixed `auto_level` gating in `BK_CEP`:** singing mode now gates output levelling on `e->cep.voiced` instead of `e->ps.last_f0` (which was capped at `500 Hz` and time-skewed relative to `cep.lat`).
- **Fixed quiet fricative warping in `cep_frame()`:** soft `/s/` onsets and tails (`0.0005 < rms <= min_rms`) are now classified over `active` instead of `v_active`, matching the formant-shift guard.
- **Backend-switch & hygiene fixes:** added `sf_reset()` (preserving `h12_ema`) on `BK_CEP → BK_PSOLA`; skipped unnecessary silence hold when toggling back during `sw_phase == 1`; removed dead `e->hf_blend`; added denormal flushing in `bq_run()` and `np_bq_step()`; logged `WARN` for missing Windows `--mon` devices; UTF-8-encoded non-ASCII characters in Windows interactive console `stdin_thread` (with UTF-8-safe backspace); warned on invalid `--set-at` arguments; used deterministic synchronous `np_load()` in offline mode when `!np->use_pipe`; fixed non-atomic `np->init_tried` read in `np_start_load_async()`; pre-reserved `ref_buf`/`cap_in` in `aec_win.cpp`.

### Python app & UI (`n3k0vc/`)
- **Removed dead `crossover` slider:** *"Natural highs above"* no longer had any effect after `v1.9.0` removed RubberBand's LR4 band split, and moving it falsely marked presets `"edited"`. Removed from `PRESET_KEYS`, `TONE_KEYS`, `PARAMS`, `PRESETS`, `MASC_PRESETS`, and `DEFAULTS` (legacy `old_ver < 3` config migration still reads it directly from raw JSON).
- **Fixed test-recording & playback lifecycle:** added `_stop_playback()` and called it from `record_sample()`, `stop()`, and `shutdown()`; cancelled Linux recordings now unlink partial WAV files and restore `last_recording`; `play_sample()` returns `bool` so `rec_lbl` only says `"– playing back"` when playback actually starts.
- **Device, tray, mode & resilience fixes:** prevented unplugged saved devices from being permanently overwritten on `save_config()` and fell back to the system default device; cleaned up `echo` and `prev_default_source` on missing-binary `start()` failure; disabled `max_st` outside `PITCH_AUTO`; synced late-initialized tray icons with live state; emitted accurate `bk=0` in demo singing mode; wrapped `proc.kill()` in `Engine.stop()`; closed `proc.stdout`/`proc.stderr` in reader-thread `finally:` blocks; added `encoding="utf-8", errors="replace"` to `pactl()`.

### Scripts, CI, tests & docs
- `install-linux.sh`: checked `import ensurepip, venv` so Debian/Ubuntu installs without `python3-venv` fail fast with a clear message.
- `launch.sh`: rebuilt partial `.venv` missing `pip` via `python3 -m venv --clear`.
- `build.sh` / `build_win.sh`: moved `trap` cleanup before compile steps and linked `USE_AEC=0` Windows builds with `gcc`.
- `.github/workflows/build.yml`: added Windows CI smoke test for `pitch_mode=0` (`backend=cepstral`) plus finiteness checks on `out.f32`; updated `workflow_dispatch` example tag to `v1.9.1`.
- `tests/`: checked `np.isfinite`, `underflows_dry`, and `ps_underflows` on backend switch (`offline_test.py`); guarded optional `ffmpeg`/`pgrep` calls (`adaptation_test.py`, `gui_smoke_test.py`).
- `README.md`: updated release badge (`v1.8.1 → v1.9.1`), clarified `v1.2–v1.7` vs `v1.8+` PSOLA latency, and labeled Singing + FlashSR latency as `78 ms offline / ≈94 ms live`.

## 1.9.0 (2026-12-19)

Major **singing-mode quality, latency, and simplicity upgrade**: completely replaces **RubberBand R3** in *"Off · singing"* (`0 st`) mode with a **single-pass True-Envelope Minimum-Phase Cepstral Shifter** (`CepStage`), preserving 100% of the singer's real phase, glottal pulses, vibrato, breath, and transients — and **removing the RubberBand dependency entirely** on both Linux and Windows.

### Highlights (`voicechanger_engine.c`)
- **Single-pass True-Envelope Minimum-Phase Cepstral Shifter (`BK_CEP`):**
  - Replaces dual `rbA + rbB` RubberBand R3 instances (where `rbB` was previously run unused at `0 st`!) and eliminates the separate 16 ms `SFStage` hop in singing mode.
  - Uses iterative **True-Envelope** estimation (Imai 1983, 3 iterations) with sharp `Lmax = 128` (`nfft = 2048` standard) / `Lmax = 96` (`nfft = 1024` low-latency) liftering, `6.5–8.5 kHz` high-frequency taper, `±22 dB` envelope gain range, and a **high-F0 soprano safety cap** (`L <= 0.85 * T0` above `180 Hz`, up to `700 Hz`) to prevent harmonic valley dip-bias and comb artifacts.
  - Runs speaker-anchored Peterson & Barney warp, `H1*–H2*` vocal weight, LF-style glottal tilt, aspiration breath, and sibilant-aware `fric` handling in the same single STFT pass.
  - Exact `10 ms` look-ahead gate preserved via `dl_gate[(dl_pos + GATE_LOOKAHEAD) % dl_len]` with zero extra latency.
  - Bit-transparent identity path (`corr = 0.988–0.989` incl. 80 Hz HPF, `±0.01 dB` across all bands).
- **Zero external DSP dependencies:** removed RubberBand from `voicechanger_engine.c`, `build.sh`, `build_win.sh`, `install-linux.sh`, and `.github/workflows/build.yml`. Linux engine now links only against `libc` and `libm`; Windows builds are faster and smaller with no RubberBand runtime DLLs.

### Benchmarks (`v1.8.1` RubberBand R3 → `v1.9.0` True-Envelope Cepstral, `0 st`)
- **End-to-end latency:** **`129.0 ms → 53.3 ms`** std (`−75.7 ms`, **2.4× faster**); **`97.0 ms → 32.0 ms`** low-latency (`−65.0 ms`, **3.0× faster**); singing + FlashSR **`153.2 ms → 77.6 ms`**.
- **CPU:** **`6.6% → 4.1%`** std (**−38%**); **`4.2% → 2.3%`** low-latency (**−45%**).
- **Sing0st M→F Light (8M):** `P(f) 0.042 → 0.126` (**3.0×**) | `UTMOS 3.733 → 3.892` (**+0.159**)
- **Sing0st M→F Medium (8M):** `P(f) 0.174 → 0.239` (**+0.065**) | `UTMOS 3.394 → 3.717` (**+0.323**)
- **Sing0st M→F Strong (8M):** `P(f) 0.252 → 0.379` (**+0.127**) | `UTMOS 3.123 → 3.520` (**+0.397**)
- **Sing0st M→F Med `ll=1` (8M):** `P(f) 0.148 → 0.241` (**+0.093**) | `UTMOS 3.362 → 3.709` (**+0.347**)
- **Sing0st F→M Medium (8F):** `P(m) 0.231 → 0.275` (**+0.044**) | `UTMOS 2.872 → 3.097` (**+0.225**)
- **Sing0st F→M Strong (8F):** `P(m) 0.285 → 0.376` (**+0.091**) | `UTMOS 2.755 → 2.927` (**+0.172**)
- **Reference speech Med / Strong (3):** `P(f) 0.948 → 0.972` / `0.967 → 0.979` | `UTMOS 2.682 → 3.143` (**+0.461**) / `2.538 → 2.971` (**+0.433**)
- **Reference singing stem (60 s active):** Light `0.960 → 0.981` · Med `0.974 → 0.987` · Strong `0.979 → 0.989` · Med `ll=1` `0.972 → 0.984`.
- **Speech mode (`BK_PSOLA`):** unchanged (`P=0.774 / UTMOS=3.388`, `103.4 ms`, `0/0/0` underflows).

### UI, tests & docs
- Updated `n3k0vc/main_window.py`, `tests/offline_test.py` (added cepstral gate-onset + 520 Hz soprano AC RMS checks and tightened singing latency check to `≤ 60 ms`), `tests/gui_smoke_test.py`, `README.md`, and `docs/banner.svg`.

## 1.8.1 (2026-12-19)

Fixes bugs, races, and edge cases uncovered by a fresh three-domain whole-codebase scan (C/C++ engine & neural pipeline, Python app/UI, and scripts/CI/packaging) for both Linux and Windows.

### C/C++ engine & Neural Polish (`neural_polish.h`, `voicechanger_engine.c`)
- **Fixed async FlashSR startup race (HIGH):** `np_load()` previously set `available = 1` before warmup inference and `worker_th` creation, letting the audio thread race concurrently against the loader thread. Warmup now runs via an explicit `bypass_avail` flag, `worker_th` finishes starting (or falling back), and `available = 1` + `init_tried = 1` are published last with release/acquire ordering.
- **Smooth LR4 crossover ramp:** live Feminine ↔ Masculine switches now ramp `np->xover_hz` smoothly (`≤ 125 Hz`/block) instead of jumping 1 kHz instantaneously.
- **Windows console, AEC & race hardening:** locked `g_p.neural_polish` before spawning `stdin_thread` for `READY` latency reporting; switched Windows interactive console `stdin_thread` to non-blocking `ReadConsoleInputW` line accumulation (no longer hangs shutdown waiting for Enter); capped the Windows `aec_render` drain loop per block (`max 8` iterations); widened Windows `utf8_path` log buffer (`2560 → 3840`).
- **Minor engine fixes:** added `fflush(stderr)` to `run_offline` `READY` and `wav_start` `WARN`, guarded `wav_write(n <= 0)`, closed previous `--dump-f0` handles / warned on open failure / closed on live exit, always clamped `formant_target()` to `[0.7, 1.5]`, and called `tt_recompute()` when turning `auto_formant` off mid-`spk_xfade`.

### Python app & UI (`n3k0vc/`)
- **Fixed stuck `"relearning…"` across `restart()` (HIGH):** `restart()` now resets per-engine state (`_awaiting_relearn_epoch`, `_calib_end_t`, `last_sw_count`, `_np_state`, `_np_unavailable`) via a shared `_reset_engine_state()` helper, and closes `self.echo` if VB-Cable is missing during restart.
- **Fixed stranded system default mic (HIGH, Linux):** all cleanup paths and `_on_default_mic(False)` now restore whenever `self.prev_default_source` is set (even if the user unchecked the toggle during `"starting"`).
- **UI & reliability fixes:** added `ParamRow.set_tooltip()` so Masculine mode updates `warp`'s slider/value tooltips cleanly with the reset/scroll suffix; handled `"Neural Polish init failed"` in `_on_warning()` and avoided duplicate unavailable toasts; ignored `angleDelta().y() == 0` in `Slider.wheelEvent()`; prevented `Space` from hijacking focused buttons/combos; blocked manual `Play back` while recording is active; capped `PresetCard` `"edited"` badge width; retried `self._tray()` when enabling tray icon; stored post-call timestamp in `_win_raw_devices()`; closed `proc.stdin` in a `finally` block in `Engine.stop()`.

### Scripts, packaging, CI, tests & docs
- **Windows installer & CI (`installer/n3k0vc.iss`, `.github/workflows/build.yml`):** switched `CloseApplications=force` (fixes upgrades stalling on close-to-tray), cleared stale root `{app}\*.dll` in `[InstallDelete]`, pinned CI Python installs to `-r requirements.txt pyinstaller`, checked `choco` exit code, and added `*.sh text eol=lf` in `.gitattributes`.
- **Linux build & installer (`install-linux.sh`, `launch.sh`, `install.sh`, `build.sh`, `build_win.sh`):** cleaned managed subdirs (preserving `.venv`) and removed stale binary in `install-linux.sh` + failed non-zero if `build.sh` fails; added `python3-venv` check; watched `./build.sh` in `launch.sh` and dropped destructive `uv venv --clear` on reinstall; fixed 2-pass Desktop Entry `Exec=` escaping (`%` + double-quote + string-value) and added Masculine metadata in `install.sh`; added RubberBand `>= 3.0` check and made `-march=x86-64-v2` opt-in in `build.sh`; added `trap` cleanup, atomic `.tmp` output, and `g++` link in `build_win.sh`.
- **Tests & docs:** asserted `underflows_b` and `underflows_dry` in `tests/offline_test.py` (and removed dead `glottal()` vars); aligned CPU figure (`~1.6%`), Linux `pipewire` / `python3-venv` requirements, and `assets/models/README.md` crossover frequencies (`8.2 / 9.2 kHz`).

## 1.8.0 (2026-12-19)

Significant **naturalness, latency, and realtime-smoothness upgrade** across both pure DSP and Hybrid Neural Polish — every change was individually ablated and benchmarked before vs. after.

### Pure-DSP naturalness (`voicechanger_engine.c`)
- **Interpolated TD-PSOLA (adjacent-grain blending on `rho > 1.02`):** blends neighboring phase-aligned voiced grains when upward shifting would otherwise repeat the exact same glottal pulse. Zero extra latency.
  - **Fem Light (M):** `P(f) 0.442 → 0.461` | `UTMOS 3.394 → 3.430` (**+0.036**)
  - **Fem Medium (M):** `UTMOS 3.264 → 3.276` (**+0.012**)
  - **Fem Strong (M):** `UTMOS 3.106 → 3.217` (**+0.111**!)
  - **Fem Strong (reference speech):** `P(f) 0.960 → 0.961` | `UTMOS 3.264 → 3.269` (**+0.005**)
- **3-tier `1/F` band-limited 8-tap Blackman-sinc resampling:** eliminates high-frequency fold-back aliasing when `F > 1.05` (cutoffs `1.0`, `1/1.15`, `1/1.30`).
- *(Ablated and reverted: repeated-mark micro-jitter/shimmer, GCI peak pull, and low-voicing mixed-excitation all degraded `UTMOS` vs. baseline.)*

### Hybrid FlashSR & lossless latency cuts (`neural_polish.h`, `voicechanger_engine.c`)
- **Lower-latency FlashSR streaming (`hop=256 / 16 ms, pad=128 / 8 ms`):** halves raw neural delay (`48.3 ms → 24.3 ms`), raises `7.5–24 kHz` HF-SNR (`24.1 → 26.3 dB`), and smooths chunk boundaries (`1.50× → 1.25×`).
- **Pipelined double-buffered worker thread (live mode):** moves ONNX Runtime inference off the realtime audio callback (`~9.8 ms` spikes → `< 0.05 ms` buffer swap, `40.3 ms` added live / `24.3 ms` offline).
- **Mode-aware LR4 crossover (`9.2 kHz` Fem / `8.2 kHz` Masc):** keeps `0–8 kHz` 100% pure DSP (eliminating the `-0.09` to `-0.14` MOS dip seen in `v1.7.1`) while restoring **`+26.9` to `+42.0 dB`** of studio air:
  - **Hyb Masc Med (F):** `UTMOS` `3.548 → 3.562` (**+0.014** vs DSP, **+0.109** vs `v1.7.1`), `+33.1 / +42.0 dB`
  - **Hyb Masc Med (reference speech):** `UTMOS` `2.629 → 2.643` (**+0.014** vs DSP), `+26.9 / +27.7 dB`
  - **Hyb Fem Med (M):** `Δ` vs DSP improved `−0.087 → −0.030`, `+31.8 / +30.8 dB`
  - **Hyb Fem Med (reference speech):** `Δ` vs DSP improved `−0.137 → −0.036`, `+3.0 / +16.6 dB`
- **`BLOCK_SIZE` `512 → 256` (`−16.0 ms` end-to-end I/O buffering):**
  - **Pure DSP:** `119 → 103 ms` standard (`104 → 88 ms` low-latency), **CPU `1.6%`**, `0/0/0` underflows, `corr = 0.989`.
  - **Hybrid FlashSR:** `168 → 144 ms` live (`136 → 112 ms` offline).
  - Scaled all block-rate timers (`nf_pair_sq`, `tt_tick`, `spk_cusum`, `spk_xfade`, `sw_gain`, `lvl_gain_db`, `m_blocks`, `blocks % 94`) to preserve exact wall-clock behavior while keeping `v1.7.1` ring/buffer jitter headroom (`g_out_ring`, `g_mon`, Linux `play_attr`/`monitor_thread`).

### Post-audit fixes
- Added `reset_gen` / `next_seq` / `out_seq` sequence & generation tracking under `work_lock` in `neural_polish.h` (fixes worker-state race on rapid live toggle OFF → ON, drops stale completions, and falls back smoothly to delayed DSP `d` on any missed deadline instead of hard-zeroing HF).
- Added a one-shot ORT warmup inference in `np_load()` before setting `available = 1` so JIT/arena init never misses the first 16 ms live hop.
- Used atomic acquire/release accesses on `active_lat` and `available`, added `--np-pipe` smoke testing to Windows CI (covering `np_worker_loop` + `pthread_cond_wait` under winpthreads), fixed the stale `+ 32.0` speech latency assertion in `tests/offline_test.py`, and refreshed stale `README.md`/`aec_win.cpp` comments.

## 1.7.1 (2026-12-19)

Fixes bugs and edge cases uncovered by a full three-domain whole-codebase audit (C/C++ engine, Python app/UI, and scripts/CI/packaging) for both Linux and Windows.

### C/C++ engine & Neural Polish (`voicechanger_engine.c`, `neural_polish.h`, `aec_win.cpp`)
- **Non-blocking async FlashSR loading:** toggling *Neural Polish (FlashSR)* ON live now loads ONNX Runtime and `flashsr.onnx` on a background thread with release/acquire atomics instead of stalling the audio thread.
- **Cutout-free live toggle ON:** added an `NP_LAT` priming countdown when enabling Neural Polish from idle so dry audio stays at 100% until delay/output buffers fill (zero ~42.5 ms silence cutout). Startup with `neural_polish=1` stays immediately aligned and now includes `+48 ms` in `READY latency_ms=`.
- **Windows Unicode & pipe/console fixes:** added `fopen_utf8()` for `--offline` and `--dump-f0`; fixed Windows `stdin_thread` exiting immediately on redirected files/`NUL` and hanging on non-key console events; added `L"_internal\\onnxruntime.dll"` search paths, UTF-8 stderr logging, and `GetLastError()`/`dlerror()` diagnostics; logged ORT inference/shape errors once and reset `prev_tail` on failure.
- **Signal, I/O & DSP robustness:** guarded Linux `pa_simple_read`/`write` errors on normal signal shutdown, added `wav_write()` short-write/`ferror`/4 GiB overflow checks, added `strtod()` validation in `apply_kv()`, discarded overlong stdin lines until `\n`, checked `pthread_create()` before `pthread_join()`, moved `last_f1..f4`/`last_b1..b2` updates after outlier rejection in `tt_analyze()`, kept `fa`/`fb` RubberBand FIFO trimming in lockstep, and removed the dead `ref_buf` bound check in `aec_win.cpp`.

### Python app & UI (`app.py`, `n3k0vc/`)
- **Windows UI & device fixes:** wrapped the hero card virtual-mic label so `CABLE Output (VB-Audio Virtual Cable)` never clips; exposed `force=True` on `list_devices()`/`find_vbcable_sink()` so the `⟳` rescan button bypasses the 1.5 s cache; stopped `win_play_timer` before starting a new recording and prevented failed auto-playbacks from falling back to unrelated prior recordings; prevented `_devices_changed()` from wiping saved device IDs when combos are empty.
- **Signal safety, `NaN`/`Inf` & error handling:** replaced async-signal-unsafe `QTimer.singleShot()` inside signal handlers with a polled flag; filtered non-finite floats in `Engine._read_out()`, `PowerButton`, `ThinBar`, `PitchGraph`, and `_on_meter()` (`vbins`, `lat`, `f_out`); required `ERROR ` prefix before treating stderr lines as fatal errors (and exact `READY` boundary).
- **Mode, profile & theme polish:** prevented `--mode` CLI overrides from leaking into `config.json` via direct `prev_default_source` saves; cleared stale `prev_default_source` when stopping after manual mic changes; tracked `_np_unavailable` cleanly so `WARN Neural Polish` toasts aren't clobbered; reset `a_val`/`applied_lbl` during relearn; updated `warp` tooltip on Feminine ↔ Masculine switch; stopped active `Toggle` animation in `sync()`; fixed `left_scroll` margins/sizing and `QScrollArea` transparent viewport; replaced hardcoded Feminine purple surfaces in `PresetCard`/`QMenu` with theme tokens; reaped `pw-record` after `kill()`; caught `OverflowError` per-field and cleaned up `config.tmp` on save failure; capped `VirtualMic.ensure()` polling deadline and reaped early-exit procs.

### Scripts, CI, packaging, tests & docs
- **Clean-Windows MSVC runtime bundling (`.github/workflows/build.yml`):** bundled `vcruntime140.dll`, `vcruntime140_1.dll`, and `msvcp140.dll` next to `onnxruntime.dll` so Neural Polish works on clean Windows 10/11 PCs without requiring a separate VC++ Redistributable.
- **CI hardening:** pinned and verified official Microsoft SHA-256 digests for both ONNX Runtime `v1.32.0` archives, added `concurrency:` and `upload-artifact` fallback for Linux, moved workflow expressions to `env:`, checked `ldd` for `not found`, removed duplicate `assets/models/` copy in Windows `.zip`/`.exe`, and smoke-tested the actual PyInstaller `dist/N3K0VoiceChanger/` bundle.
- **Build & installer scripts:** updated `launch.sh` to rebuild when `neural_polish.h` or `third_party/ort/*.h` change; added `pkg-config`/`/usr` RubberBand fallback in `build.sh`; fixed `read -r -a` swallowing `pkg-config` errors in `build_win.sh`; hardened `install-linux.sh` (`python3` check, tarball validation, clean `ort/` replacement, `curl` fallback on `gh` errors); escaped `$DIR` in `install.sh`; added `[InstallDelete]` for `_internal` & old `assets\models` in `installer/n3k0vc.iss`; added `.gitattributes` `export-ignore` for Windows/CI-only files in Linux tarballs.
- **Tests & docs:** expanded `tests/offline_test.py` (`.exe` support, strict `READY`/`DONE` parsing) and `tests/gui_smoke_test.py` (`np` telemetry check, PID filter); updated `.gitignore` and refreshed stale `README.md` descriptions (`Viterbi`, `F3/F4 VTL`, layout tree).

## 1.7.0 (2026-12-19)

Pure-DSP naturalness polish **plus** optional toggleable **Hybrid DSP + Neural Polish (FlashSR)** — with the model (`487 KB`, Apache-2.0) and ONNX Runtime `v1.32.0` **bundled directly inside both Linux and Windows releases** (zero extra user downloads).

### Pure-DSP naturalness upgrades (`voicechanger_engine.c`)
- **8-tap Blackman-windowed sinc interpolation:** replaced 4-tap Catmull-Rom grain resampling with a 1024-phase, 8-tap Blackman-sinc lookup table (exact tap alignment at `k=3`).
- **Soft COLA grain energy compensation:** compensates overlap energy variations smoothly on voiced marks (`pow(clampd(Tout/L, 0.5, 1.5), 0.5)`).
- **Glottal-cycle-locked breath modulation:** aligns breathiness phase toward `SF_LAT`-delayed pitch-mark phase with gentle per-block steering (no block-rate clicks).
- **Minimum-phase source-filter EQ:** folds `SFStage` gain response to minimum phase via real-cepstrum folding to eliminate pre-echo, paired with transient-aware `gs[k]` smoothing (`0.90` on voicing flips / sharp onsets, `0.65` steady state).
- **Full glottal spectral tilt:** smooth LF-style tilt across ~120 Hz – 6.2 kHz (`-2.0 × light` dB/oct Feminine, `+1.0 × light` dB/oct Masculine, centered at 700 Hz).
- **Speaker-anchored Peterson & Barney warp:** anchors non-uniform formant warp frequencies to the speaker's estimated vocal-tract scale (`est_gm / REF_MALE_GM`).
- **Soft Feminine anti-fry cushion:** gentle pitch lift on vocal-fry dips (`dev < -3.5 st`, factor `0.20`, cap `1.0 st`).
- **Benchmark (`DSP`, zero extra latency, ~1.7% CPU, 12M + 12F Mini LibriSpeech):** Fem Medium `P(f) 0.84 / UTMOS 3.24`, Fem Strong `P(f) 0.97 / UTMOS 3.11`, Masc Light `P(m) 0.42 / UTMOS 3.47`, Masc Medium `P(m) 0.94 / UTMOS 3.36`, Masc Strong `P(m) 0.97 / UTMOS 3.30`.

### Optional Hybrid DSP + Neural Polish (`neural_polish.h`, `assets/models/flashsr.onnx`, `n3k0vc/`)
- **Toggleable *Neural Polish (FlashSR)* switch** in the Voice card (off by default for lowest latency; toggle live with smooth comb-free fade out/in).
- **Dynamically loaded ONNX Runtime `v1.32.0` C API** (`dlopen` on Linux, `LoadLibraryW` on Windows) — zero hard link dependency and graceful pure-DSP fallback if runtime/model is absent.
- **Exact linear-phase 31-tap Kaiser FIR decimation (`48 → 16 kHz`):** eliminates the 18-sample Butterworth phase lag across the crossover (`corr 0.9995`, `NP_LAT = 2316` samples / `+48.3 ms`).
- **7.5 kHz Linkwitz-Riley 4th-order crossover:** keeps `< 7.5 kHz` 100% pure DSP and uses streaming FlashSR (`16 → 48 kHz`) to synthesize clean `7.5–24 kHz` studio air.
- **Peak-anchored inference:** pins FlashSR's internal peak normalization inside the discarded left padding (`seg[0] = max(cpk, gpeak)`) with spike clamping and silent-hop tail fade-out to eliminate quiet-chunk pumping and clicks.
- **Soft limiter runs after Neural Polish** so restored HF air cannot clip above `−0.5 dBFS`.
- **Benchmark (native C engine, `RTF ≈ 0.28–0.29×` / ~3.5× faster than real time):**
  - **Masculine Medium (reference speech):** `UTMOS` **`2.524 → 2.543 (+0.019)`**, **`12–18 kHz: +25.0 dB`**, **`18–23 kHz: +27.5 dB`**.
  - **Feminine Medium (reference speech):** `UTMOS` `2.932 → 2.919 (-0.013)` (neutral within noise), `18–23 kHz: +4.4 dB`. *(Note: `UTMOS` downsamples to 16 kHz, so it does not score 8–24 kHz restoration.)*
- **Bundled release assets:** `build-linux-tarball` bundles `ort/libonnxruntime.so*` + `assets/models/flashsr.onnx`; `build-windows` bundles `onnxruntime.dll` + `assets/models/flashsr.onnx` and smoke-tests `--set neural_polish=1` outside MSYS2 PATH.

### Post-audit fixes
- Fixed undeclared `p.neural_polish` in `engine_meter()` (thread-safe snapshot under `g_lock`).
- Fixed `.gitignore` `ort/` → `/ort/` so `third_party/ort/` headers are tracked by git and included in CI builds.
- Fixed `+0.5`-sample offset in `init_sinc_table()`, 220 Hz spectral-tilt step, and block-rate GCI phase snapping.
- Switched Windows model/runtime path handling in `neural_polish.h` to wide-char APIs (`GetModuleFileNameW`, `_wfopen`, `LoadLibraryW`) and fixed resource leak on `fail:`.
- Disabled ORT intra-op spin-waiting, guarded non-finite samples & output tensor bounds, cleared stale Neural Polish delay/filter states when settled to 0, and made toggle crossfades comb-filter-free.
- Fixed `INFO ` stderr lines being misclassified as `ERROR` in `n3k0vc/audio.py`.
- Fixed Windows AEC `+10 ms` latency double-counting in `MainWindow._on_meter`.
- Wired `np=` meter telemetry for unavailable-runtime warnings, cleared stale calibration timers on mode switches, and wrapped the left column in a borderless scroll area for shorter displays/DPI scaling.

## 1.6.1 (2026-12-19)

Fixes bugs and edge cases uncovered by a full Linux + Windows audit of the engine, GUI, audio routing, scripts, and tests.

### C/C++ engine & builds (`voicechanger_engine.c`, `build.sh`, `build_win.sh`)
- **NaN/Inf input & output guards:** sanitized `in[i]` and `out[i]` with `isfinite()` so a single bad sample can no longer poison biquad/envelope/PSOLA state.
- **Worst-case `Psola` grain reach:** clamped `L` to keep `F * L` within the look-ahead budget at extreme settings (e.g., `75 Hz`, `−12 st`, `1.5×`), preventing dropouts/underflows.
- **Windows `stdin_thread` shutdown hang:** replaced blocking `fgets()` on Windows with `PeekNamedPipe` / `WaitForSingleObject` + `ReadFile`, ensuring clean exit, `wav_stop()`, and `ma_device_uninit()` on `SIGINT`/`SIGTERM`.
- **Crossfade & adaptation fixes:** paused `tt_analyze` during `spk_xfade` (stopping `est_log2`/`METER timbre=` oscillation), cancelled `spk_xfade`/`spk_cusum` on `voice_mode` switch or when `auto_formant=0`, cleared stale `last_f1..last_f4` in `tt_seed_bins`, tracked `pt_voiced_streak` per committed frame, aligned `tt_analyze` to the accepted `block_idx` frame, fixed `PT_HI_HZ` boundary clamping, prevented `H1`/`H2` search-bin overlap at 96–110 Hz, matched `Psola.rmsc` size to `PS_HIST`, defaulted `conf_init` to `NAN` so explicit `--conf-init 0.0` maps to minimum weight, triggered `fast_slew` when switching `BK_RB → BK_PSOLA`, consumed `--set-at` arguments even when full, and echoed `relearn_epoch` (`rep=%d`) + Windows AEC `extra_lat_ms` in `METER`.
- **Build scripts:** added safe bash array quoting for `pkg-config` flags in `build_win.sh` and guarded `-march=x86-64-v2` to `x86_64` in `build.sh`.

### Python app, scripts & tests (`app.py`, `n3k0vc/`, `launch.sh`, `tests/`)
- **Reset/calibration race & guards:** tracked `rep` reset epoch (`_awaiting_relearn_epoch`) so stale queued `METER` lines can no longer immediately complete `Calibrate` or overwrite cleared profiles; guarded `Calibrate` in demo mode and when `auto_formant` / `PITCH_AUTO` is disabled; removed `or pprog >= 0.99` tautology from `f0_est` persistence.
- **Non-destructive `--mode` & safer startup/shutdown:** prevented `--mode` CLI overrides from overwriting `config.json`; cleaned up `echo`/`defmic` and set error state on `start()` failures during `restart()`; skipped `restart()` in demo mode; prevented `_apply_default_mic(True)` from overwriting `prev_default_source` with `""`; managed Windows playback timer (`win_play_timer`) and `autostart_timer` in `_cancel_recording()`/`shutdown()`; polled `pw-record` early exit and guarded `RECORD_DIR.mkdir()` against `OSError`.
- **Config & widget hardening:** rejected `bool` and non-finite `NaN`/`inf` floats in `config.load()`, stopped aliasing `DEFAULTS["mode_profiles"]`, switched `h12_est` sentinel from `0.0` to `None` (preserving genuine `0.0 dB` measurements), fixed empty `XDG_CONFIG_HOME`/`APPDATA`, fixed `mode_profiles` restore for missing keys / `bool` `pitch_mode` / `_cur_presets()`, fixed `_update_profile({})` bar when `timbre_est == 0`, guarded `pitch_word`/`timbre_word`/`Slider.setValue`/`LevelMeter.set` against `NaN`/`inf`, stopped `Segmented` animation on instant select and restricted clicks to left button, and prevented `self.cfg` mutation in demo mode.
- **Linux/Windows reliability:** preloaded `libc.prctl` once at import (avoiding `ctypes.CDLL` inside `preexec_fn` after `fork()`), omitted redundant `preexec_fn` for `voicechanger_engine`, added a 1.5 s cache to `_win_raw_devices()`, reaped killed subprocesses with `wait()`, added a 5 s mtime guard to `acquire_lock()` 0-byte cleanup, relaxed `gcc` requirement in `launch.sh` when binary is up to date + `uv venv --clear`, and hardened `tests/gui_smoke_test.py` / `tests/offline_test.py` / `tests/adaptation_test.py`.

## 1.6.0 (2026-12-19)

Major **auto-adaptation upgrade** (pure DSP, zero extra latency, ~1.3% CPU): smarter, faster, vowel-balanced speaker tracking with zero false resets and smooth crossfades.

### Voice engine (`voicechanger_engine.c`)
- **Shared Viterbi pitch tracking + leaky log2-F0 histogram median:** removed the duplicate 12 kHz YIN tracker and now feed `PitchTracker` directly from `Psola`'s 5 ms Viterbi contour (`rf` periodicity, streak, RMS, and slope-gated). Tracks a 96-bin leaky log2-F0 histogram median with confidence-adaptive decay and Empirical Bayes cold start — immune to laughs, falsetto spikes, and vocal fry.
- **Bandwidth-gated Aberth-Ehrlich LPC root solving + F3/F4 VTL estimator:** replaced greedy grid peak-picking on `GM(F1..F3)` with exact LPC polynomial roots (frequency + bandwidth), nasal-murmur & spectral-floor ghost-pole rejection (`e3 ≥ e1 − 34 dB`, `e4 ≥ e3 − 18 dB`), and `F3/F4` uniform-tube VTL scaling mapped to the familiar Hz scale (`REF_MALE_GM = 1239 Hz`, `REF_FEMALE_GM = 1413 Hz`). Improves male/female separation from Cohen's *d* `2.32` → `2.83` (`F/M = 1.140`).
- **Scale-invariant vowel-cluster balancing:** groups accepted oral vowels into 4 VTL-invariant `(F1/F3, F2/F3)` bins and takes the median across populated bins. Sustained single vowels (4 s `/u/`) cause **`0.00%` timbre drift**; 26-speaker Mini LibriSpeech stability std is **`0.99%` (female) / `1.07%` (male)** with **`1.0 s` median lock**.
- **Joint dual-timescale speaker-change detector (replaces binary reset):** tracks fast pitch & VTL probes with CUSUM agreement (and removes the octave-folding bug that previously blocked male↔female swaps!). Zero false resets across 26 LibriSpeech speakers and a 1.2 s falsetto burst; cleanly switches on real 1-octave male↔female swaps (`LibriSpeech 1272 → 2035`, `sw=1`) with a smooth ~0.6 s anchor→probe crossfade (fixes the `w = 1.0 → 0.10` cliff in `tt_relearn`).
- **Iseli & Alwan (2004) `H1*−H2*` vocal-weight correction:** cancels `F1`/`F2` influence from `H1−H2`, gates updates to clean open/mid vowels (`F1_out > 2.0 × F0`), and slows the EMA time constant from `~0.18 s` → `~2.7 s` to eliminate syllable-to-syllable pumping.
- **Confidence-adaptive slew & deadband:** faster initial settle while uncertain, tight deadbands (`0.20 st` pitch / `0.006` timbre) once locked so the voice stays rock-solid; Fixed shift + Adapt off remains 100% frozen.
- **Extended CLI & telemetry:** optional `--h12-init <dB>` and `--conf-init <0..1>` flags; `METER` now adds `vbins`, `sw`, `h12`, `conf`.

### App & tests
- **Guided 3-second calibration (`main_window.py`):** added a **Calibrate** button next to **Relearn** (*"Say clearly: ah… ee… oo…"*) with live vowel-shape coverage (`X/4 vowels`) displayed in the profile card.
- **Smarter persistence (`config.py`, `main_window.py`):** stores `h12_est` and `profile_conf`, only saves once confidence is solid (never persists transient spikes), migrates `config_version` `3 → 4` by re-learning timbre cleanly in ~1 s, and triggers the *"New voice detected – adapting…"* toast strictly from `sw` counter increments.
- **Expanded regression tests (`tests/adaptation_test.py`):** added 4 s sustained `/u/` drift test, 1.2 s falsetto-burst immunity test, and 1-octave male→female speaker-swap test.

### Objective benchmark (Mini LibriSpeech `dev-clean-2`)
- **Masculine Medium:** `P(male)` **`0.94`** (up from `0.89`), `UTMOS` **`3.37`** (up from `3.33`).
- **Masculine Strong:** `P(male)` **`0.97`** (up from `0.96`), `UTMOS` **`3.35`** (up from `3.28`).
- **Feminine (reference speech):** Medium `P(female) = 0.94 / UTMOS = 3.34`, Strong `0.96 / 3.29`.

## 1.5.1 (2026-12-19)

Fixes subtle dual-mode switching bugs found in the post-1.5.0 full-codebase audit.

### Voice engine
- **Instant formant snap on Feminine ↔ Masculine switch (`voicechanger_engine.c`):** switching `voice_mode` while **Adapt to my voice** is enabled now snaps `formant_cur` directly to the new target (instead of slewing `1.19 → 0.81` over ~4.75 seconds at `0.08/s`).

### App & scripts
- **Remember per-mode slider settings (`main_window.py`, `config.py`):** switching between Feminine and Masculine modes now saves and restores each mode's custom `preset`, `pitch_mode`, `auto_formant`, and slider values in `config.json` (`mode_profiles`), instead of wiping custom tweaks on switch. Guards against `bool` values during restore.
- **Clean parameter order on mode switch (`main_window.py`):** send the new mode's preset values before `voice_mode` so the engine never briefly processes a block with mismatched settings.
- **Minor theme & script hygiene (`main_window.py`, `install-linux.sh`, `tests/gui_smoke_test.py`):** use `T.INPUT_HI` for initial input-meter color, explicitly check for `curl` in `install-linux.sh` when `gh` is unavailable, pass POSIX forward-slash icon path in `gui_smoke_test.py`, and test live Feminine → Masculine → Feminine switching and profile preservation.

## 1.5.0 (2026-12-19)

Adds **Masculine mode** (pure DSP, zero extra latency) with a **live matching blue/cyan theme**, calibrated on 14 female Mini LibriSpeech `dev-clean-2` speakers.

### Voice engine
- **`voice_mode` (`MODE_FEM = 0`, `MODE_MASC = 1`):**
  - Downward auto pitch shift `[-max_st, 0.0]` targeting `130 / 110 / 96 Hz` (`Light / Medium / Strong`).
  - Adaptive formant target calibrated to `REF_FEMALE_GM = 1385 Hz`, clamped `[0.79, 1.0]` so already-male voices pass through cleanly without shifting upward.
  - Exact log-domain inverse Peterson & Barney non-uniform formant warp when `formant < 1.0`.
  - Heavier glottal vocal weight in Masculine mode: attenuates `H1` relative to `H2` (adaptive toward `H1–H2 = 2 dB` when Adapt is on, fixed `-6.0 × light` dB when off).
  - Downward fricative (`/s/`, `/sh/`) shifting (`fric < 1.0`, range `0.75–1.25`).
  - Pitch-range compression when `intonation < 1.0` in Auto mode (trims upward swoops fully, dips by `0.5×`).
  - Anti-boom contour dip at `340 Hz` (`-1.5 × amt` dB) in Masculine mode (keeps `950 Hz` anti-honk dip in Feminine mode).
  - Smooth mode-switch reset for `h12_ema` and `fast_slew`.
- **Calibrated Masculine presets** (14 female Mini LibriSpeech speakers; raw `P(male) 0.016`, `UTMOS 4.20`):
  - **Light** (`0.88×`, `130 Hz`): `P(male) = 0.46`, `UTMOS = 3.46`
  - **Medium** (`0.81×`, `110 Hz`): `P(male) = 0.89`, `UTMOS = 3.33`
  - **Strong** (`0.79×`, `96 Hz`): `P(male) = 0.96`, `UTMOS = 3.28`

### App & theme
- **Top-bar `♀ Feminine` / `♂ Masculine` switcher** with instant live theme switching (zero restart):
  - **Feminine:** violet/pink dark-glass theme with cyan input pitch line.
  - **Masculine:** steel blue/cyan dark-glass theme with warm amber input pitch line.
- Mode-aware preset cards, subtitle, slider labels (*Heavier voice weight*, *Deeper s-sounds*, *Pitch variation*, *Male resonance shape*), widened parameter ranges (`formant 0.75–1.40×`, `target_hz 85–260 Hz`, `pitch_st -12..+12 st`, `intonation 0.60–1.60×`, `fric 0.80–1.20×`, `body -10..+6 dB`), and `--mode fem|masc` CLI override.
- Added Masculine adaptation regression checks to `tests/adaptation_test.py` and refreshed `docs/screenshot.png` + added `docs/screenshot-masculine.png`.

## 1.4.3 (2026-12-19)

Fixes additional subtle bugs and edge cases found in a deep Windows + Linux codebase audit.

### Windows fixes
- **UTF-8 command-line arguments (`voicechanger_engine.c`, `build_win.sh`):** convert `GetCommandLineW()` via `CommandLineToArgvW` to UTF-8 at startup (linking `-lshell32`), fixing non-ASCII microphone/speaker names failing to match `miniaudio`'s UTF-8 device list (and non-ASCII `--offline` paths).
- **Monitor & loopback startup checks (`voicechanger_engine.c`):** check `ma_device_start()` return values for `dev_mon` and `dev_loop`; cleanly uninit/free on failure so `READY` never falsely reports `aec=1`.
- **Native window/tray icon on Windows (`main_window.py`):** use `assets/icon.ico` directly on Windows instead of relying on Qt's SVG imageformat plugin.

### Cross-platform & Linux fixes
- **Stale contour offset cleared outside Auto mode (`voicechanger_engine.c`):** explicitly zero `ps.contour_sm` and `contour_st` when `pitch_mode != PITCH_AUTO` so switching from Auto → Singing → Fixed never leaves a stale contour offset.
- **Engine spawn error handling & cleanup (`main_window.py`, `audio.py`):** catch `OSError` when launching the engine, close any leftover PipeWire echo-cancel client before `vmic.ensure()` failure returns, and write `echo-cancel.conf` explicitly as UTF-8.
- **Toast resize clamping & idle graph CPU (`widgets.py`, `main_window.py`):** extract `Toast.reposition()` and call it in `resizeEvent()` so visible toasts re-clamp on window shrink; prune old points and skip idle repaints in `PitchGraph` when hidden or stopped.
- **Fixed-shift hint wording (`main_window.py`):** show `"lowered by X semitones"` for negative shifts instead of `"raised by -X semitones"`.
- Updated default `AppVersion` in `installer/n3k0vc.iss`.

## 1.4.2 (2026-12-19)

Makes **Fixed shift** and **Adapt to my voice = off** strictly deterministic (no drifting trackers or hidden automatic resets), and fixes upgrading from pre-1.4 lock files on Linux.

### Voice engine
- **No more drifting voice weight when Adapt is off (`voicechanger_engine.c`):** when `auto_formant` is off, `h12_ema` is no longer updated and **Lighter voice weight** applies a fixed, constant `6.0 × light` dB boost on voiced frames instead of wandering as you talk.
- **Strictly constant pitch in Fixed shift (`voicechanger_engine.c`, `main_window.py`):** **Livelier melody** (`intonation`) now runs only in **Auto · speech** mode (and its slider is disabled in Fixed shift / Singing modes), so Fixed shift truly holds your exact configured semitone shift.
- **Frozen trackers & speaker-reset guard (`voicechanger_engine.c`):** `pt_analyze()` freezes `est_log2`, `outliers`, `ready`, and `speaker_changed` outside **Auto · speech** mode (still computing live `f0_now` for the graph and LPC `F1` guard); `tt_analyze()` is skipped when `auto_formant` is off; automatic speaker-change resets never fire when both **Adapt to my voice** and **Auto · speech** are off (the manual **Relearn** button still works).

### App
- **Fixed stale 0-byte `instance.lock` on Linux upgrades (`app.py`):** safely removes unheld 0-byte lock files left behind by pre-1.4 `fcntl.flock` versions (still respects an active `flock` if a pre-1.4 copy is running) and recovers from dead PIDs via `QLockFile.removeStaleLockFile()`.
- Updated tooltips for **Livelier melody** and **Lighter voice weight** (`config.py`).

## 1.4.1 (2026-12-18)

Bug-fix release from a full-codebase audit covering both Windows and Linux.

### Windows fixes
- **Fixed WebRTC AEC3 loopback source (`voicechanger_engine.c`):** capture from the actual Windows default playback device (`pDeviceID = NULL`) instead of the monitor dropdown selection (which defaulted to the first listed output device on Windows).
- **Fixed UTF-8 handling on Windows (`config.py`, `audio.py`, `voicechanger_engine.c`):** explicitly use UTF-8 for `config.json`, `--list-devices` JSON, and engine stdio pipes, and open recording WAV paths with `_wfopen()` via UTF-16 conversion so non-ASCII usernames/device names work properly.
- **Fixed `QComboBox` dropdown arrow on Windows (`app.py`):** pass `(C.ASSETS / "chevron.svg").as_posix()` into Qt QSS so backslashes are not parsed as CSS escapes.
- **Fixed shutdown race & `NaN` safety in WAV writer (`voicechanger_engine.c`):** join `stdin_thread` before calling `wav_stop()`, and guard `wav_write()` against non-finite samples before converting to 16-bit PCM.

### Cross-platform & Linux fixes
- **Fixed recording state cleanup (`main_window.py`):** stopping, restarting, or losing the engine mid-recording now cancels the timer, terminates any active `pw-record` process, and resets the Record button/label.
- **Fixed bogus "New voice detected" toast (`main_window.py`):** reset `last_pready` when stopping or clicking **Relearn**.
- **Hardened `apply_param()`, `handle_line()`, and `run_offline()` (`voicechanger_engine.c`):** exact `"quit"` command match, `relearn` only triggers when `v >= 0.5`, and close open offline file handles on error paths.
- **Widget edge-case guards (`widgets.py`):** prevent division by zero in `Segmented._seg_at()` at zero width, and wrap/clamp `Toast.show_message()` inside narrow windows.

## 1.4.0 (2026-12-18)

Adds native Windows 10/11 (x64) support alongside Linux, built automatically via GitHub Actions.

### Windows port
- **WASAPI audio backend (`voicechanger_engine.c`):** added a `#ifdef _WIN32` audio path powered by vendored [`miniaudio.h`](third_party/miniaudio.h) (v0.11.26) for low-latency capture, playback to **VB-Cable** (`CABLE Input`), headphone monitoring, and WASAPI loopback capture, plus `--list-devices` JSON enumeration.
- **In-engine WebRTC AEC3 (`aec_win.h`, `aec_win.cpp`):** optional echo cancellation on Windows powered by MSYS2's `webrtc-audio-processing-1` with 10 ms frame buffering (`cap_in` / `cap_out`), controlled via `--echo-cancel 1` and single-threaded reference feeding to avoid data races.
- **Zero-dependency test recording on Windows:** added `record <path>` / `record_stop` stdin commands in the engine writing standard 48 kHz mono 16-bit PCM WAV files, with async playback via stdlib `winsound`.
- **MSYS2 build & CI packaging (`build_win.sh`, `n3k0vc.spec`, `.github/workflows/build.yml`):** compiles `voicechanger_engine.exe` under MSYS2 UCRT64, bundles all `/ucrt64/bin/*.dll` dependencies, runs headless smoke tests (`--list-devices` + `--offline`), packages the GUI with PyInstaller, and attaches `n3k0-voice-changer-<version>-windows-x64.zip` to tagged GitHub Releases.

### Cross-platform app fixes
- Replaced Linux-only `fcntl.flock` single-instance locking in `app.py` with Qt's cross-platform `QLockFile`.
- Added frozen PyInstaller path resolution and `%APPDATA%\n3k0-voice-changer` config storage in `n3k0vc/config.py`.
- Added a Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) and `CREATE_NO_WINDOW` in `n3k0vc/audio.py` so `voicechanger_engine.exe` never flashes a console or outlives the GUI.
- Added `EchoCancel.active` tracking across Linux and Windows, hid the Linux-only default-mic toggle on Windows, and used `os.startfile()` for opening the recordings folder on Windows.

## 1.3.0 (2026-12-18)

Adds optional acoustic echo cancellation so PC playback (games, videos, calls) is ignored by the microphone.

### App
- **Echo cancellation (ignore PC audio):** new toggle in the **Devices** tab powered by PipeWire's built-in WebRTC echo canceller (`libpipewire-module-echo-cancel` + `libspa-aec-webrtc`) in `monitor.mode = true`.
  - Runs as a self-contained `pipewire -c` client (`preexec_fn=set_pdeathsig`, cleaned up automatically on stop, crash, or quit) — no extra packages or system config edits needed.
  - Automatically taps the monitor of your default playback output so games, browsers, and calls don't need any routing changes.
  - Disables WebRTC's extra AGC, noise suppression, and HPF so it cancels echo without coloring your voice or fighting the engine's own filters.
  - Excludes the internal `N3K0_VoiceChanger_AEC` source from the microphone picker, updates the live latency readout (`≈+10 ms`), and falls back cleanly to the raw mic if unavailable.
- **Audit fixes:**
  - Close the echo-cancel helper cleanly if the engine exits unexpectedly (`_on_exit()`).
  - Roll back saved `prev_default_source` if setting the system default mic fails.
  - Set `node.virtual = true` on the echo-cancel virtual source and tightened the toggle description so all Devices-tab controls fit comfortably without scrolling.

## 1.2.2 (2026-12-18)

Fixes random timbre spikes (e.g. jumping up to 1.20×+) when speaking in a higher or lighter voice.

### Voice engine
- **Prevented LPC formant tracker from locking onto fundamental pitch (`F0`):** excluded peaks below `max(250, 1.15 × F0)` when searching for `F1` and widened the LPC lag-window bandwidth from 40 Hz to 80 Hz so individual harmonics don't masquerade as `F1` (which previously shifted `F1`/`F2`/`F3` down by one slot and collapsed the timbre estimate on higher/lighter speech).
- **Prevented false speaker resets & timbre jumps:** tightened the timbre acceptance window from `±0.5` to `±0.45` octaves, decayed pitch/timbre outlier counters during silence and in-range speech instead of letting them accumulate indefinitely, and switched automatic timbre relearning to hold the previous estimate until 25 fresh frames are ready instead of snapping back to the unadapted preset ratio.
- **Recalibrated `REF_MALE_GM` to `1163 Hz`** on Mini LibriSpeech (ratio `1.19`). On high-register reference speech, timbre now tracks stably around `1300 Hz` (instead of dropping to `1029 Hz` and spiking timbre to `1.20×+`).

### App
- Updated voice-profile resonance description thresholds to match the recalibrated LPC reference (`1163 Hz`).

## 1.2.1 (2026-12-18)

Bug-fix release addressing issues found during the post-1.2.0 audit.

### Voice engine
- Reject non-finite (`NaN`/`Inf`) parameter values in `apply_param()` and `clampd()` so bad CLI or stdin input cannot poison DSP state.
- Output leveller now gates on the Viterbi tracker's `ps.last_f0` instead of the raw YIN `pt.f0_now`, improving alignment and reducing dropouts on short voiced syllables.
- Fixed Nyquist bin magnitude in the source-filter breathiness synthesizer and cleared `h1_boost_db` when unvoiced.
- Close `--dump-f0` output file cleanly and free allocated RubberBand / PulseAudio handles on init error paths.

### App & scripts
- Fixed invisible `Toast` notifications intercepting mouse clicks after fading out (enabled `WA_TransparentForMouseEvents` and hid the widget once opacity reaches 0).
- `VirtualMic.ensure()` now verifies `N3K0_VoiceChanger_Sink` actually exists even if `pw-loopback` is still alive, and cleans up `pw-loopback` on timeout.
- Persisted `prev_default_source` in `config.json` while active so the system default mic can be restored on next launch after a crash or `SIGKILL`.
- Made v1.0/v1.1 → v1.2 preset migration check the full old preset signature so customized presets keep their edits; guarded `config_version` parsing.
- Live pitch graph now includes the intonation contour offset (`ct`).
- Guarded single-key shortcuts while a device dropdown popup is open, disabled test recording in `--demo` mode, caught missing `xdg-open` in `open_folder()`, and quoted `Exec=` in `install.sh`.

## 1.2.0 (2026-12-18)

A new speech engine that removes most of the "processed" sound. It is still pure DSP with no neural models, and it has lower latency.

### Voice engine
- **New real-time PSOLA speech engine** for *Auto* and *Fixed* pitch modes. It is a causal, grain-by-grain version of Praat's "Change gender".
  - Pitch: normalised cross-correlation candidates every 5 ms on a 12 kHz copy, then a **fixed-lag Viterbi** path with Boersma's octave-jump and voicing costs (25 ms decision delay; 10 ms in low-latency mode). Compared with Praat's pitch track it agrees within 3.5 % on 96 % of voiced frames.
  - Pitch marks: pitch-synchronous, kept at the same point in each glottal cycle by cross-correlation. Unvoiced parts use a jittered 4 ms grid.
  - Synthesis: Hann grains with half-length max(T/F, T/ρ), cubic interpolation and fractional positions, re-spaced at the new period. Each grain is read F× faster to shift the formants. Intonation (*Livelier melody*) is now applied per pitch period.
  - Measured with UTMOS on the reference speech set plus 12 male LibriSpeech voices: naturalness at the same settings rose **from 1.96 to 3.42 on male voices**, close to offline Praat (3.47), and **from 2.89 to 3.28 on reference speech**.
- **RubberBand R3 now runs only in singing mode** (*Off · singing*). Switching modes fades out, swaps engines, re-aligns the dry and gate delay lines, then fades back in.
- **Lower latency:** speech ≈119 ms end-to-end (≈104 ms in low-latency mode), down from ≈145 ms. CPU use fell from ~10 % to ~1.5 % of one core.
- **Fixed: the output leveller always ran into its +12 dB limit.** It integrated the raw error instead of steering toward the needed gain, so quiet mics were boosted into the limiter. It now converges at up to 2 dB/s.
- **Retuned presets:** Light 1.13×, Medium 1.19× and Strong 1.25× timbre. 1.19× equals the female/male formant ratio measured on LibriSpeech. The adaptive timbre is capped at 1.25×, because larger shifts sound like a child rather than a woman. The extra fricative lift now defaults to 1.00×, since PSOLA already moves s/sh sounds together with the formants.
- The engine reports latency and the active engine in its telemetry (`lat=`, `bk=`). Offline mode adds `--set-at SECONDS:key=value` and `--dump-f0 FILE` for tests.

### App
- The latency readout follows the active engine live.
- Updated low-latency description, tooltips (the *Natural highs* crossover applies to singing mode only) and About text.
- Settings migrate automatically: unmodified 1.0/1.1 presets move to the 1.2 values, while customised settings, devices and the voice profile are kept.

### Tests
- New checks for speech-engine transparency, the latency budget, output pitch accuracy (within 1 st of the target), deep-voice underflows, and engine switching mid-stream. The GUI test now checks which engine is active.

## 1.1.0 (2026-12-18)

Major DSP feminization upgrade — pure non-neural real-time DSP calibrated across multi-speaker benchmarks while staying under 150 ms end-to-end latency.

### Voice engine
- **Source-Filter STFT stage** (1024-pt FFT, 256-sample hop, cepstral pitch/voicing + pitch-adaptive liftered envelope) layered after the dual RubberBand R3 crossover:
  - **Non-uniform formant warp** (*Female resonance shape*): residual frequency-dependent shift following Peterson & Barney female/male ratios (front-vowel F2 moves most, back-vowel F2 least) on top of RubberBand's uniform formant scale.
  - **Adaptive lighter vocal weight** (*Lighter voice weight*): measures actual output H1–H2 and boosts H1 toward a feminine target (~12 dB), automatically backing off to 0 dB for voices that are already light.
  - **Pulse-synchronous breathiness**: envelope-shaped aspiration noise above ~2 kHz modulated synchronously with output pitch phase.
  - **Fricative lift** (*Brighter s-sounds*): raises unvoiced s/sh/f spectral centroids into the feminine range.
- **Rise-biased intonation expansion** (*Livelier melody*): expands upward pitch inflections more than downward dips around the speaker's learned mean (active only when pitch is being shifted), paired with octave-error correction and a 3-point median F0 contour.
- **Identity bypass:** already-female voices (0 st pitch shift and ~1.00× formant ratio) bypass both RubberBand stretchers cleanly.
- **Calibrated speaker adaptation:** recalibrated the LPC timbre reference (`REF_MALE_GM = 1140 Hz`) on Mini LibriSpeech (`dev-clean-2`, 26 speakers), giving accurate adaptation across deep male, average male, and female speakers.
- **Mains-hum & stability fixes:** upgraded input high-pass filter to 4th-order Butterworth (80 Hz), raised YIN floor to 70 Hz and gated pitch tracking when the noise gate is closed (preventing 50/60 Hz USB/XLR hum from locking pitch), and expanded the RubberBand jitter cushion to 16 ms (zero underflows under dynamic pitch modulation).
- **Calibrated presets:** tuned **Light** (`1.18×` / `165 Hz`), **Medium** (`1.24×` / `185 Hz`), and **Strong** (`1.30×` / `205 Hz`) for stronger feminine classification without sacrificing naturalness.

### App
- New **Character** tab for fine-tuning *Livelier melody*, *Female resonance shape*, *Lighter voice weight*, *Breathiness*, and *Brighter s-sounds* (with per-slider double-click reset and *Reset to preset*).
- Updated Timbre slider range to `1.40×`, calibrated voice-profile resonance descriptions to the new LPC reference, and added automatic config migration from v1.0 presets.
- Updated latency readouts (`≈ 145 ms` standard / `≈ 115 ms` low-latency) and refreshed screenshots.

## 1.0.0 (2026-12-18)

First public release.

### Voice engine
- Dual RubberBand R3 band-split engine: the lows get pitch and formant shifting, while the highs get pitch shifting only and keep their natural breath and sibilance. The bands are sample-aligned through an LR4 crossover.
- Fixed formant scaling under pitch shift. R3's formant scale is relative to the shifted envelope, which caused double shifting before.
- **Speaker adaptation:** a YIN pitch tracker and an LPC formant (vocal-tract) tracker learn each voice and tailor the pitch and timbre shift. New speakers are detected automatically.
- Automatic noise gate that follows the measured noise floor (10 ms look-ahead, −40 dB floor).
- Automatic output leveller, soft optical compressor, tone EQ, and a −0.5 dBFS soft limiter.
- Fixed: control commands could get stuck behind stdio buffering. Fixed: alignment is now kept after buffer underflows.
- Offline mode for testing (`--offline in.f32 out.f32`).

### App
- New Qt 6 interface: dark glass design, animated power button, preset cards, live pitch graph, voice-profile panel, level meters, and tabs for devices, tone, dynamics, test recording and app settings.
- PipeWire virtual microphone ("N3K0 Voice Changer Mic"), optional system default mic while live.
- Hear-myself monitor, 8 s test recording with playback, A/B bypass, tray icon, and keyboard shortcuts.
- Single instance, child processes never outlive the app, settings in `~/.config/n3k0-voice-changer/`.
