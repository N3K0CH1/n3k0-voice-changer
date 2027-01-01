// SPDX-License-Identifier: GPL-3.0-or-later
//! Thread-safe Kotlin <-> Rust JNI bridge for `com.n3k0.voicechanger.N3k0PlatformBridge`.
//! Handles Android OS primitives outside Slint's scope:
//!   - Edge-to-edge WindowInsetsCompat + IME height + hardware Back dispatch + haptics
//!   - Foreground Service + Media Notification + Quick Settings Tile + Floating Mini-Orb actions
//!   - 3-tier "Best of Both" routing (Shizuku / Built-in Wireless ADB / Standalone) + ashmem SHM FD
//!   - Storage Access Framework pickers (.onnx/.index/.n3k0profile/audio) + ShareSheet + Clipboard
//!   - Headphone detection + Thermal throttling signals + Experimental Cellular Call HAL probe
//!
//! JNI local-reference discipline: EVERY outbound call runs inside `env.with_local_frame(...)`
//! so the permanently attached `GameActivity` (`android_main`) thread never leaks local refs.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jdouble, jdoubleArray, jint, jintArray, JNI_FALSE, JNI_TRUE};
use jni::{JNIEnv, JavaVM};

use crate::engine_ffi::{FullTelemetry, ParamId};
use crate::engine_transport::{EngineTransport, SharedMemTelemetryReader};

#[derive(Debug, Clone)]
pub struct RoutingStateSnapshot {
    pub detected_tier: i32, // 0=Standalone, 1=Built-in Wireless Bridge, 2=External Shizuku
    pub shizuku_installed: bool,
    pub shizuku_running: bool,
    pub shizuku_authorized: bool,
    pub wireless_paired: bool,
    pub write_secure_granted: bool,
    pub bridge_connected: bool,
    pub shm_fd: i32,
    pub boot_auto_start: bool,
    pub all_apps_mode: bool,
    pub target_apps_summary: String,
    pub wizard_step: i32,
    pub wizard_status: String,
    pub oem_hint: String,
    pub floating_orb_enabled: bool,
    pub overlay_granted: bool,
    pub battery_unrestricted: bool,
    pub call_hal_probed: bool,
    pub call_hal_supported: bool,
    pub call_hal_summary: String,
    pub call_mode_enabled: bool,
    pub pairing_busy: bool,
}

#[derive(Debug, Clone)]
pub enum PlatformEvent {
    SafeInsets {
        top_dp: f32,
        bottom_dp: f32,
        left_dp: f32,
        right_dp: f32,
        ime_dp: f32,
    },
    AppPaused(bool),
    RoutingState(RoutingStateSnapshot),
    BaseDownloadProgress {
        running: bool,
        progress: f32,
        status: String,
    },
    CaptureSilenced(bool),
    TargetAppsJson(String),
    SelfTestResult {
        ok: bool,
        msg: String,
    },
    HeadphonesChanged(bool),
    ThermalLevel(i32),
    ExternalAction(String),
    FilePicked {
        kind: String,
        path: String,
    },
    RecordPermission(bool),
    Toast {
        kind: String,
        text: String,
    },
}

struct JniState {
    vm: Option<JavaVM>,
    bridge_cls: Option<GlobalRef>,
}

type EventWakeFn = Box<dyn Fn() + Send + Sync>;
type BackHandlerFn = Box<dyn Fn() -> bool + Send + Sync>;

static JNI_STATE: OnceLock<Mutex<JniState>> = OnceLock::new();
static EVENT_TX: OnceLock<Mutex<Option<mpsc::Sender<PlatformEvent>>>> = OnceLock::new();
static EVENT_WAKE: OnceLock<Mutex<Option<EventWakeFn>>> = OnceLock::new();
static BACK_HANDLER: OnceLock<Mutex<Option<BackHandlerFn>>> = OnceLock::new();
static APP_PAUSED: AtomicBool = AtomicBool::new(false);

fn state_lock() -> &'static Mutex<JniState> {
    JNI_STATE.get_or_init(|| {
        Mutex::new(JniState {
            vm: None,
            bridge_cls: None,
        })
    })
}

pub fn set_event_sender(tx: mpsc::Sender<PlatformEvent>) {
    let lock = EVENT_TX.get_or_init(|| Mutex::new(None));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
}

pub fn clear_event_sender() {
    if let Some(lock) = EVENT_TX.get() {
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    if let Some(lock) = EVENT_WAKE.get() {
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

pub fn set_event_wake(cb: impl Fn() + Send + Sync + 'static) {
    let lock = EVENT_WAKE.get_or_init(|| Mutex::new(None));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(cb));
}

pub fn set_back_handler(cb: impl Fn() -> bool + Send + Sync + 'static) {
    let lock = BACK_HANDLER.get_or_init(|| Mutex::new(None));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(cb));
}

pub fn clear_back_handler() {
    if let Some(lock) = BACK_HANDLER.get() {
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

pub fn is_app_paused() -> bool {
    APP_PAUSED.load(Ordering::Acquire)
}

fn send_event(ev: PlatformEvent) {
    if let Some(lock) = EVENT_TX.get() {
        if let Some(ref tx) = *lock.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = tx.send(ev);
        }
    }
    if let Some(lock) = EVENT_WAKE.get() {
        if let Some(ref wake) = *lock.lock().unwrap_or_else(|e| e.into_inner()) {
            wake();
        }
    }
}

#[cfg(target_os = "android")]
pub fn init_from_android_app(app: &i_slint_backend_android_activity::AndroidApp) {
    let vm_ptr = app.vm_as_ptr() as *mut jni::sys::JavaVM;
    if vm_ptr.is_null() {
        return;
    }
    if let Ok(vm) = unsafe { JavaVM::from_raw(vm_ptr) } {
        let bridge_cls = vm.attach_current_thread().ok().and_then(|mut env| {
            let out = env.with_local_frame(16, |env| -> jni::errors::Result<Option<GlobalRef>> {
                let activity =
                    unsafe { JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
                let loader_res =
                    env.call_method(&activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[]);
                std::mem::forget(activity);
                let loader = match loader_res.and_then(|v| v.l()) {
                    Ok(o) => o,
                    Err(_) => return Ok(None),
                };
                let cname = env.new_string("com.n3k0.voicechanger.N3k0PlatformBridge")?;
                let cls_obj = env
                    .call_method(
                        &loader,
                        "loadClass",
                        "(Ljava/lang/String;)Ljava/lang/Class;",
                        &[JValue::Object(&cname)],
                    )?
                    .l()?;
                Ok(Some(env.new_global_ref(cls_obj)?))
            });
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
            out.ok().flatten()
        });
        let mut g = state_lock().lock().unwrap_or_else(|e| e.into_inner());
        g.vm = Some(vm);
        g.bridge_cls = bridge_cls;
    }
}

/// Runs `f` inside an explicit JNI local reference frame (`64` slots) and clears any pending
/// Java exception before returning so ART's local reference table can never overflow.
fn with_bridge<R>(f: impl FnOnce(&mut JNIEnv<'_>, &JClass<'_>) -> Option<R>) -> Option<R> {
    let g = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    let vm = g.vm.as_ref()?;
    let cls_ref = g.bridge_cls.as_ref()?;
    let mut env = vm.attach_current_thread().ok()?;
    let cls: &JClass = cls_ref.as_obj().into();
    let frame_res = env.with_local_frame(64, |env| -> jni::errors::Result<Option<R>> {
        let res = f(env, cls);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
            return Ok(None);
        }
        Ok(res)
    });
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
        return None;
    }
    frame_res.ok().flatten()
}

static WARNED_JNI_METHODS: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();

#[cfg(test)]
static JNI_WARN_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn warn_jni_none(method: &'static str) {
    let set = WARNED_JNI_METHODS.get_or_init(|| Mutex::new(HashSet::new()));
    let mut guard = set.lock().unwrap_or_else(|e| e.into_inner());
    if guard.insert(method) {
        #[cfg(test)]
        JNI_WARN_COUNT.fetch_add(1, Ordering::SeqCst);
        #[cfg(target_os = "android")]
        log::warn!("JNI {method}() failed or bridge VM unavailable (suppressing repeats)");
    }
}

fn with_bridge_named<R>(
    method: &'static str,
    f: impl FnOnce(&mut JNIEnv<'_>, &JClass<'_>) -> Option<R>,
) -> Option<R> {
    let res = with_bridge(f);
    if res.is_none() {
        warn_jni_none(method);
    }
    res
}

fn call_void(method: &'static str, sig: &str, args: &[JValue<'_, '_>]) {
    let _ = with_bridge_named(method, |env, cls| {
        env.call_static_method(cls, method, sig, args).ok()?;
        Some(())
    });
}

fn call_str(method: &'static str) -> String {
    with_bridge_named(method, |env, cls| {
        let v = env
            .call_static_method(cls, method, "()Ljava/lang/String;", &[])
            .ok()?
            .l()
            .ok()?;
        if v.is_null() {
            return Some(String::new());
        }
        let js = JString::from(v);
        let s: String = env.get_string(&js).ok()?.into();
        Some(s)
    })
    .unwrap_or_default()
}

fn call_bool(method: &'static str) -> bool {
    with_bridge_named(method, |env, cls| {
        env.call_static_method(cls, method, "()Z", &[])
            .ok()?
            .z()
            .ok()
    })
    .unwrap_or(false)
}

fn call_int(method: &'static str) -> i32 {
    with_bridge_named(method, |env, cls| {
        env.call_static_method(cls, method, "()I", &[])
            .ok()?
            .i()
            .ok()
    })
    .unwrap_or(-1)
}

pub fn on_rust_ready() {
    call_void("onRustReady", "()V", &[]);
}

pub fn mark_native_destroyed() {
    call_void("markNativeDestroyed", "()V", &[]);
}

pub fn should_preserve_bridge_on_exit() -> bool {
    call_bool("shouldPreserveBridgeOnExit")
}

pub fn is_activity_recreating_on_exit() -> bool {
    call_bool("isActivityRecreatingOnExit")
}

#[cfg(test)]
pub(crate) mod test_spy {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    pub static LAST_LIVE_IS_BRIDGE: AtomicBool = AtomicBool::new(false);
    pub static LAST_FGS_LIVE: AtomicBool = AtomicBool::new(false);
    pub static FGS_SYNC_COUNT: AtomicUsize = AtomicUsize::new(0);
    pub static BRIDGE_STOP_COUNT: AtomicUsize = AtomicUsize::new(0);

    pub fn reset() {
        LAST_LIVE_IS_BRIDGE.store(false, Ordering::SeqCst);
        LAST_FGS_LIVE.store(false, Ordering::SeqCst);
        FGS_SYNC_COUNT.store(0, Ordering::SeqCst);
        BRIDGE_STOP_COUNT.store(0, Ordering::SeqCst);
    }
}

pub fn set_last_live_is_bridge(is_bridge: bool) {
    #[cfg(test)]
    test_spy::LAST_LIVE_IS_BRIDGE.store(is_bridge, Ordering::SeqCst);
    call_void(
        "setLastLiveIsBridge",
        "(Z)V",
        &[JValue::Bool(is_bridge as u8)],
    );
}

pub fn bridge_stop_engine() {
    #[cfg(test)]
    test_spy::BRIDGE_STOP_COUNT.fetch_add(1, Ordering::SeqCst);
    call_void("bridgeStopEngine", "()V", &[]);
}

pub fn has_preserved_live_bridge_session() -> bool {
    call_bool("hasPreservedLiveBridgeSession")
}

pub fn last_bypassed_state() -> bool {
    call_bool("isLastBypassedState")
}

pub fn last_muted_state() -> bool {
    call_bool("isLastMutedState")
}

pub fn get_data_dir() -> String {
    call_str("getDataDir")
}

pub fn get_asset_dir() -> String {
    call_str("getAssetDir")
}

pub fn get_ort_lib_path() -> String {
    call_str("getOrtLibPath")
}

pub fn has_record_permission() -> bool {
    call_bool("hasRecordPermission")
}

pub fn is_headphones_connected() -> bool {
    call_bool("isHeadphonesConnected")
}

pub fn request_record_permission() {
    call_void("requestRecordPermission", "()V", &[]);
}

pub fn set_system_bar_appearance(light_bars: bool) {
    call_void(
        "setSystemBarAppearance",
        "(Z)V",
        &[JValue::Bool(light_bars as u8)],
    );
}

pub fn perform_haptic(kind: i32) {
    call_void("performHaptic", "(I)V", &[JValue::Int(kind)]);
}

pub fn probe_routing() {
    call_void("probeRouting", "()V", &[]);
}

pub fn start_wireless_wizard() {
    call_void("startWirelessWizard", "()V", &[]);
}

pub fn stop_wireless_wizard() {
    call_void("stopWirelessWizard", "()V", &[]);
}

pub fn open_wireless_settings() {
    call_void("openWirelessSettings", "()V", &[]);
}

pub fn submit_pairing_code(code: &str) {
    let _ = with_bridge_named("submitPairingCode", |env, cls| {
        let jc = env.new_string(code).ok()?;
        env.call_static_method(
            cls,
            "submitPairingCode",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&jc)],
        )
        .ok()?;
        Some(())
    });
}

pub fn reset_wireless_pairing() {
    call_void("resetWirelessPairing", "()V", &[]);
}

pub fn download_contentvec() {
    call_void("downloadContentVec", "()V", &[]);
}

pub fn cancel_contentvec_download() {
    call_void("cancelContentVecDownload", "()V", &[]);
}

pub fn delete_rvc_voice(path: &str) -> bool {
    with_bridge_named("deleteRvcVoice", |env, cls| {
        let jp = env.new_string(path).ok()?;
        env.call_static_method(
            cls,
            "deleteRvcVoice",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&jp)],
        )
        .ok()?
        .z()
        .ok()
    })
    .unwrap_or(false)
}

pub fn attach_shizuku() {
    call_void("attachShizuku", "()V", &[]);
}

pub fn reconnect_bridge() {
    call_void("reconnectBridge", "()V", &[]);
}

pub fn disconnect_bridge() {
    call_void("disconnectBridge", "()V", &[]);
}

pub fn set_boot_auto_start(enabled: bool) {
    call_void("setBootAutoStart", "(Z)V", &[JValue::Bool(enabled as u8)]);
}

pub fn set_all_apps_mode(enabled: bool) {
    call_void("setAllAppsMode", "(Z)V", &[JValue::Bool(enabled as u8)]);
}

pub fn toggle_target_app(pkg: &str) {
    let _ = with_bridge_named("toggleTargetApp", |env, cls| {
        let jp = env.new_string(pkg).ok()?;
        env.call_static_method(
            cls,
            "toggleTargetApp",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&jp)],
        )
        .ok()?;
        Some(())
    });
}

pub fn run_self_test() {
    call_void("runSelfTest", "()V", &[]);
}

pub fn toggle_floating_orb(enabled: bool) {
    call_void("toggleFloatingOrb", "(Z)V", &[JValue::Bool(enabled as u8)]);
}

pub fn open_battery_settings() {
    call_void("openBatterySettings", "()V", &[]);
}

pub fn probe_call_hal() {
    call_void("probeCallHal", "()V", &[]);
}

pub fn set_call_mode_enabled(enabled: bool) {
    call_void("setCallModeEnabled", "(Z)V", &[JValue::Bool(enabled as u8)]);
}

pub fn update_foreground_state(live: bool, bypassed: bool, muted: bool, summary: &str) {
    #[cfg(test)]
    {
        test_spy::LAST_FGS_LIVE.store(live, Ordering::SeqCst);
        test_spy::FGS_SYNC_COUNT.fetch_add(1, Ordering::SeqCst);
    }
    let _ = with_bridge_named("updateForegroundState", |env, cls| {
        let js = env.new_string(summary).ok()?;
        env.call_static_method(
            cls,
            "updateForegroundState",
            "(ZZZLjava/lang/String;)V",
            &[
                JValue::Bool(live as u8),
                JValue::Bool(bypassed as u8),
                JValue::Bool(muted as u8),
                JValue::Object(&js),
            ],
        )
        .ok()?;
        Some(())
    });
}

pub fn pick_file(kind: &str) {
    let _ = with_bridge_named("pickFile", |env, cls| {
        let jk = env.new_string(kind).ok()?;
        env.call_static_method(
            cls,
            "pickFile",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&jk)],
        )
        .ok()?;
        Some(())
    });
}

pub fn share_file(path: &str, mime: &str) {
    let _ = with_bridge_named("shareFile", |env, cls| {
        let jp = env.new_string(path).ok()?;
        let jm = env.new_string(mime).ok()?;
        env.call_static_method(
            cls,
            "shareFile",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[JValue::Object(&jp), JValue::Object(&jm)],
        )
        .ok()?;
        Some(())
    });
}

pub fn copy_to_clipboard(text: &str) {
    let _ = with_bridge_named("copyToClipboard", |env, cls| {
        let jt = env.new_string(text).ok()?;
        env.call_static_method(
            cls,
            "copyToClipboard",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&jt)],
        )
        .ok()?;
        Some(())
    });
}

/// Duplicates the active bridge's `ashmem` FD atomically under Kotlin's `AdbBridgeManager` lock.
/// Caller owns the returned FD and MUST `libc::close` it after `mmap`.
pub fn bridge_dup_shm_fd() -> i32 {
    call_int("bridgeDupShmFd")
}

/// Remote `EngineTransport` driving the `UID 2000` `N3k0AudioBridgeService` over Binder + `ashmem` seqlock.
pub struct BridgeEngineTransport {
    shm: Option<SharedMemTelemetryReader>,
    stopped: AtomicBool,
}

/// Maps a freshly duplicated, caller-owned `ashmem` FD and closes the FD immediately
/// (the kernel VMA keeps the shared-memory backing alive until `SharedMemTelemetryReader` drops).
pub(crate) fn attach_shm_fd(dup_fd: i32) -> Result<SharedMemTelemetryReader, String> {
    if dup_fd < 0 {
        return Err("UID 2000 bridge did not provide a valid ashmem FD".into());
    }
    let mapped = SharedMemTelemetryReader::map_fd(dup_fd);
    unsafe {
        libc::close(dup_fd);
    }
    mapped
}

fn attach_shm() -> Result<SharedMemTelemetryReader, String> {
    attach_shm_fd(bridge_dup_shm_fd())
}

impl BridgeEngineTransport {
    pub fn start_remote(
        low_latency: bool,
        echo_cancel: bool,
        f0_init: f64,
        timbre_init: f64,
        h12_init: f64,
        conf_init: f64,
        params: &[(String, f64)],
    ) -> Result<Self, String> {
        let ok = with_bridge_named("bridgeStartEngine", |env, cls| {
            let str_cls = env.find_class("java/lang/String").ok()?;
            let key_arr = env
                .new_object_array(params.len() as i32, str_cls, JObject::null())
                .ok()?;
            let mut vals = Vec::with_capacity(params.len());
            for (i, (k, v)) in params.iter().enumerate() {
                let jk = env.new_string(k).ok()?;
                env.set_object_array_element(&key_arr, i as i32, &jk).ok()?;
                let _ = env.delete_local_ref(jk);
                vals.push(*v);
            }
            let val_arr = env.new_double_array(vals.len() as i32).ok()?;
            env.set_double_array_region(&val_arr, 0, &vals).ok()?;
            env.call_static_method(
                cls,
                "bridgeStartEngine",
                "(ZZDDDD[Ljava/lang/String;[D)Z",
                &[
                    JValue::Bool(low_latency as u8),
                    JValue::Bool(echo_cancel as u8),
                    JValue::Double(f0_init),
                    JValue::Double(timbre_init),
                    JValue::Double(h12_init),
                    JValue::Double(conf_init),
                    JValue::Object(&key_arr),
                    JValue::Object(&val_arr),
                ],
            )
            .ok()?
            .z()
            .ok()
        })
        .unwrap_or(false);

        if !ok {
            return Err("UID 2000 virtual mic bridge failed to start audio session".into());
        }

        let shm = match attach_shm() {
            Ok(s) => s,
            Err(err) => {
                call_void("bridgeStopEngine", "()V", &[]);
                return Err(format!("UID 2000 bridge telemetry attach failed: {err}"));
            }
        };
        Ok(Self {
            shm: Some(shm),
            stopped: AtomicBool::new(false),
        })
    }

    /// Re-attaches to an already-running UID 2000 bridge session preserved across
    /// Activity recreation (orientation change / OS background reclaim) without
    /// interrupting the live audio stream.
    pub fn reattach_remote() -> Result<Self, String> {
        if !call_bool("bridgeIsAlive") {
            return Err("No active UID 2000 bridge session to reattach".into());
        }
        let shm = attach_shm()?;
        if !shm.is_alive() {
            return Err("Preserved UID 2000 bridge session is no longer alive".into());
        }
        Ok(Self {
            shm: Some(shm),
            stopped: AtomicBool::new(false),
        })
    }
}

impl Drop for BridgeEngineTransport {
    fn drop(&mut self) {
        self.stop();
    }
}

impl EngineTransport for BridgeEngineTransport {
    fn set_param_id(&self, id: ParamId, val: f64) {
        call_void(
            "bridgeSetParamId",
            "(ID)V",
            &[JValue::Int(id as i32), JValue::Double(val)],
        );
    }

    fn set_params_batch(&self, items: &[(ParamId, f64)]) {
        if items.is_empty() {
            return;
        }
        let _ = with_bridge_named("bridgeSetParamsBatch", |env, cls| {
            let ids: Vec<i32> = items.iter().map(|&(id, _)| id as i32).collect();
            let vals: Vec<f64> = items.iter().map(|&(_, v)| v).collect();
            let jids = env.new_int_array(ids.len() as i32).ok()?;
            let jvals = env.new_double_array(vals.len() as i32).ok()?;
            env.set_int_array_region(&jids, 0, &ids).ok()?;
            env.set_double_array_region(&jvals, 0, &vals).ok()?;
            env.call_static_method(
                cls,
                "bridgeSetParamsBatch",
                "([I[D)V",
                &[JValue::Object(&jids), JValue::Object(&jvals)],
            )
            .ok()?;
            Some(())
        });
    }

    fn relearn(&self) {
        call_void("bridgeRelearn", "()V", &[]);
    }

    fn record_start(&self, wet_path: &str, dry_path: &str) {
        let _ = with_bridge_named("bridgeRecordStart", |env, cls| {
            let jw = env.new_string(wet_path).ok()?;
            let jd = env.new_string(dry_path).ok()?;
            env.call_static_method(
                cls,
                "bridgeRecordStart",
                "(Ljava/lang/String;Ljava/lang/String;)V",
                &[JValue::Object(&jw), JValue::Object(&jd)],
            )
            .ok()?;
            Some(())
        });
    }

    fn record_stop(&self) {
        call_void("bridgeRecordStop", "()V", &[]);
    }

    fn rvc_load(&self, voice: &str, voice2: &str, vec: &str, fcpe: &str, index: &str) {
        let _ = with_bridge_named("bridgeRvcLoad", |env, cls| {
            let jv1 = env.new_string(voice).ok()?;
            let jv2 = env.new_string(voice2).ok()?;
            let jvc = env.new_string(vec).ok()?;
            let jfc = env.new_string(fcpe).ok()?;
            let jix = env.new_string(index).ok()?;
            env.call_static_method(
                cls,
                "bridgeRvcLoad",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                &[
                    JValue::Object(&jv1),
                    JValue::Object(&jv2),
                    JValue::Object(&jvc),
                    JValue::Object(&jfc),
                    JValue::Object(&jix),
                ],
            )
            .ok()?;
            Some(())
        });
    }

    fn rvc_unload(&self) {
        call_void("bridgeRvcUnload", "()V", &[]);
    }

    fn poll_telemetry(&self, out: &mut FullTelemetry) -> bool {
        self.shm
            .as_ref()
            .is_some_and(|r| r.poll_telemetry(out))
    }

    fn is_alive(&self) -> bool {
        self.shm
            .as_ref()
            .map_or_else(|| call_bool("bridgeIsAlive"), |r| r.is_alive())
    }

    fn stop(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            call_void("bridgeStopEngine", "()V", &[]);
        }
    }

    fn detach_without_stopping(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    fn capture_sample_rate(&self) -> u32 {
        self.shm
            .as_ref()
            .map_or(48_000, |r| r.capture_sample_rate())
    }

    fn capture_silenced(&self) -> bool {
        self.shm
            .as_ref()
            .is_some_and(|r| r.capture_silenced())
    }
}

fn jstr(env: &mut JNIEnv<'_>, s: JString<'_>) -> String {
    if s.is_null() {
        return String::new();
    }
    env.get_string(&s).map(Into::into).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Inbound Kotlin -> Rust JNI Entry Points
// ---------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnSafeInsets(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    top_dp: f32,
    bottom_dp: f32,
    left_dp: f32,
    right_dp: f32,
    ime_dp: f32,
) {
    send_event(PlatformEvent::SafeInsets {
        top_dp,
        bottom_dp,
        left_dp,
        right_dp,
        ime_dp,
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnBackPressed(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) -> jboolean {
    if let Some(lock) = BACK_HANDLER.get() {
        if let Some(ref cb) = *lock.lock().unwrap_or_else(|e| e.into_inner()) {
            return if cb() { JNI_TRUE } else { JNI_FALSE };
        }
    }
    JNI_FALSE
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnAppLifecycle(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    paused: jboolean,
) {
    let p = paused != 0;
    APP_PAUSED.store(p, Ordering::Release);
    send_event(PlatformEvent::AppPaused(p));
}

#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnRoutingState(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    detected_tier: jint,
    shizuku_installed: jboolean,
    shizuku_running: jboolean,
    shizuku_authorized: jboolean,
    wireless_paired: jboolean,
    write_secure_granted: jboolean,
    bridge_connected: jboolean,
    shm_fd: jint,
    boot_auto_start: jboolean,
    all_apps_mode: jboolean,
    target_apps_summary: JString<'_>,
    wizard_step: jint,
    wizard_status: JString<'_>,
    oem_hint: JString<'_>,
    floating_orb_enabled: jboolean,
    overlay_granted: jboolean,
    battery_unrestricted: jboolean,
    call_hal_probed: jboolean,
    call_hal_supported: jboolean,
    call_hal_summary: JString<'_>,
    call_mode_enabled: jboolean,
    pairing_busy: jboolean,
) {
    let snap = RoutingStateSnapshot {
        detected_tier,
        shizuku_installed: shizuku_installed != 0,
        shizuku_running: shizuku_running != 0,
        shizuku_authorized: shizuku_authorized != 0,
        wireless_paired: wireless_paired != 0,
        write_secure_granted: write_secure_granted != 0,
        bridge_connected: bridge_connected != 0,
        shm_fd,
        boot_auto_start: boot_auto_start != 0,
        all_apps_mode: all_apps_mode != 0,
        target_apps_summary: jstr(&mut env, target_apps_summary),
        wizard_step,
        wizard_status: jstr(&mut env, wizard_status),
        oem_hint: jstr(&mut env, oem_hint),
        floating_orb_enabled: floating_orb_enabled != 0,
        overlay_granted: overlay_granted != 0,
        battery_unrestricted: battery_unrestricted != 0,
        call_hal_probed: call_hal_probed != 0,
        call_hal_supported: call_hal_supported != 0,
        call_hal_summary: jstr(&mut env, call_hal_summary),
        call_mode_enabled: call_mode_enabled != 0,
        pairing_busy: pairing_busy != 0,
    };
    send_event(PlatformEvent::RoutingState(snap));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnBaseDownloadProgress(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    running: jboolean,
    progress: f32,
    status: JString<'_>,
) {
    send_event(PlatformEvent::BaseDownloadProgress {
        running: running != 0,
        progress: progress.clamp(0.0, 1.0),
        status: jstr(&mut env, status),
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnCaptureSilenced(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    silenced: jboolean,
) {
    send_event(PlatformEvent::CaptureSilenced(silenced != 0));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnTargetAppsJson(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    json: JString<'_>,
) {
    send_event(PlatformEvent::TargetAppsJson(jstr(&mut env, json)));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnSelfTestResult(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    ok: jboolean,
    msg: JString<'_>,
) {
    send_event(PlatformEvent::SelfTestResult {
        ok: ok != 0,
        msg: jstr(&mut env, msg),
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnHeadphonesChanged(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    connected: jboolean,
) {
    #[cfg(target_os = "android")]
    crate::engine_ffi::android_set_monitor_allowed(connected != 0);
    send_event(PlatformEvent::HeadphonesChanged(connected != 0));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnThermalLevel(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    level: jint,
) {
    send_event(PlatformEvent::ThermalLevel(level));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnExternalAction(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    action: JString<'_>,
) {
    send_event(PlatformEvent::ExternalAction(jstr(&mut env, action)));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnFilePicked(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    kind: JString<'_>,
    path: JString<'_>,
) {
    let k = jstr(&mut env, kind);
    let p = jstr(&mut env, path);
    send_event(PlatformEvent::FilePicked { kind: k, path: p });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnRecordPermission(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    granted: jboolean,
) {
    send_event(PlatformEvent::RecordPermission(granted != 0));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_n3k0_voicechanger_N3k0PlatformBridge_nativeOnToast(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    kind: JString<'_>,
    text: JString<'_>,
) {
    let k = jstr(&mut env, kind);
    let t = jstr(&mut env, text);
    send_event(PlatformEvent::Toast { kind: k, text: t });
}

// Keep unused imports suppressed cleanly on non-android host checks
#[allow(dead_code)]
fn _keep_jni_types(_a: jdouble, _b: jdoubleArray, _c: jintArray) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warn_jni_none_deduplicates_per_method_when_vm_absent() {
        let before = JNI_WARN_COUNT.load(Ordering::SeqCst);
        for _ in 0..5 {
            let _ = with_bridge_named("testDedupMethodA", |_, _| Some(()));
        }
        let after_a = JNI_WARN_COUNT.load(Ordering::SeqCst);
        assert_eq!(after_a - before, 1, "repeated calls to same missing method must warn once");

        for _ in 0..4 {
            let _ = with_bridge_named("testDedupMethodB", |_, _| Some(()));
        }
        let after_b = JNI_WARN_COUNT.load(Ordering::SeqCst);
        assert_eq!(after_b - after_a, 1, "distinct method must warn independently once");
    }
}
