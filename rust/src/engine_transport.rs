// SPDX-License-Identifier: GPL-3.0-or-later
//! Unified `EngineTransport` abstraction & lock-free `ashmem` seqlock telemetry reader.
//! Allows the same Rust controller logic to drive either:
//!   - `LocalEngineTransport`: in-process `EngineHost` (Desktop & Android Tier 0 Standalone)
//!   - `BridgeEngineTransport`: remote Android `UID 2000` `N3k0AudioBridgeService` over
//!     read-only `ASharedMemory` (`ashmem`) seqlock + Binder commands.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8};
use std::sync::Arc;

use crate::engine_ffi::{EngineHost, FullTelemetry, ParamId};

pub const BRIDGE_SHM_MAGIC: u32 = 0x4E33_4B30; // "N3K0"
pub const BRIDGE_SHM_ABI_VER: u32 = 1;
pub const BRIDGE_SHM_BYTES: usize = 4096;
pub const BRIDGE_TEL_WORDS: usize = std::mem::size_of::<FullTelemetry>().div_ceil(4);

/// Exact C ABI mirror of `N3k0BridgeShm` in `src/n3k0_android_bridge_jni.c`.
/// Every field is atomic so cross-process shared-memory access is UB-free in Rust.
#[repr(C)]
pub struct BridgeShmPage {
    pub magic: AtomicU32,
    pub abi_ver: AtomicU32,
    pub tel_size: AtomicU32,
    pub alive: AtomicU32,
    pub capture_sr: AtomicU32,
    pub capture_silenced: AtomicU32,
    pub last_event_kind: AtomicU32,
    pub event_seq: AtomicU32,
    pub tel_seq: AtomicU64,
    pub tel_words: [AtomicU32; BRIDGE_TEL_WORDS],
    pub last_event_msg: [AtomicU8; 256],
}

const _: () = assert!(std::mem::size_of::<BridgeShmPage>() <= BRIDGE_SHM_BYTES);

/// Platform-neutral live engine control & telemetry transport.
pub trait EngineTransport: Send + Sync {
    fn set_param_id(&self, id: ParamId, val: f64);
    fn set_params_batch(&self, items: &[(ParamId, f64)]);
    fn relearn(&self);
    fn record_start(&self, wet_path: &str, dry_path: &str);
    fn record_stop(&self);
    fn rvc_load(&self, voice: &str, voice2: &str, vec: &str, fcpe: &str, index: &str);
    fn rvc_unload(&self);
    fn meanvc_load(&self, _dir: &str, _ref1: &str, _ref2: &str, _preset: i32) {}
    fn meanvc_unload(&self) {}
    fn pcnsf_load(&self, _model_path: &str) {}
    fn pcnsf_unload(&self) {}
    fn seedvc_load(&self, _dir: &str, _ref_path: &str) {}
    fn seedvc_unload(&self) {}
    fn poll_telemetry(&self, out: &mut FullTelemetry) -> bool;
    fn is_alive(&self) -> bool;
    fn stop(&self);
    /// Detaches from a remote out-of-process transport (e.g. Android UID 2000 bridge) without
    /// stopping the live audio session, used when the UI Activity is recreated or background-reclaimed.
    fn detach_without_stopping(&self) {}
    fn capture_sample_rate(&self) -> u32 {
        48_000
    }
    fn capture_silenced(&self) -> bool {
        false
    }
}

/// In-process transport wrapping `Arc<EngineHost>` (Desktop + Android Tier 0 Standalone).
pub struct LocalEngineTransport {
    host: Arc<EngineHost>,
}

impl LocalEngineTransport {
    pub fn new(host: Arc<EngineHost>) -> Self {
        Self { host }
    }

    pub fn inner(&self) -> &Arc<EngineHost> {
        &self.host
    }
}

impl EngineTransport for LocalEngineTransport {
    fn set_param_id(&self, id: ParamId, val: f64) {
        self.host.set_param_id(id, val);
    }

    fn set_params_batch(&self, items: &[(ParamId, f64)]) {
        self.host.set_params_id_batch(items);
    }

    fn relearn(&self) {
        self.host.relearn();
    }

    fn record_start(&self, wet_path: &str, dry_path: &str) {
        self.host.record_start(wet_path, dry_path);
    }

    fn record_stop(&self) {
        self.host.record_stop();
    }

    fn rvc_load(&self, voice: &str, voice2: &str, vec: &str, fcpe: &str, index: &str) {
        self.host.rvc_load(voice, voice2, vec, fcpe, index);
    }

    fn rvc_unload(&self) {
        self.host.rvc_unload();
    }

    fn meanvc_load(&self, dir: &str, ref1: &str, ref2: &str, preset: i32) {
        self.host.meanvc_load(dir, ref1, ref2, preset);
    }

    fn meanvc_unload(&self) {
        self.host.meanvc_unload();
    }

    fn pcnsf_load(&self, model_path: &str) {
        self.host.pcnsf_load(model_path);
    }

    fn pcnsf_unload(&self) {
        self.host.pcnsf_unload();
    }

    fn seedvc_load(&self, dir: &str, ref_path: &str) {
        self.host.seedvc_load(dir, ref_path);
    }

    fn seedvc_unload(&self) {
        self.host.seedvc_unload();
    }

    fn poll_telemetry(&self, out: &mut FullTelemetry) -> bool {
        self.host.poll_telemetry(out)
    }

    fn is_alive(&self) -> bool {
        self.host.is_alive()
    }

    fn stop(&self) {
        self.host.stop_shared();
    }

    #[cfg(target_os = "android")]
    fn capture_sample_rate(&self) -> u32 {
        crate::engine_ffi::android_get_capture_sr()
    }

    #[cfg(target_os = "android")]
    fn capture_silenced(&self) -> bool {
        crate::engine_ffi::android_is_capture_silenced()
    }
}

#[cfg(target_os = "android")]
extern "C" {
    fn ASharedMemory_getSize(fd: libc::c_int) -> libc::size_t;
}

#[cfg(unix)]
fn query_shm_fd_size(fd: std::os::unix::io::RawFd) -> usize {
    #[cfg(target_os = "android")]
    {
        let sz = unsafe { ASharedMemory_getSize(fd) };
        if sz > 0 {
            return sz;
        }
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } == 0
        && (st.st_mode & libc::S_IFMT) == libc::S_IFREG
        && st.st_size > 0
    {
        st.st_size as usize
    } else {
        0
    }
}

/// Wait-free seqlock telemetry reader mapped over a POSIX / Android `ashmem` FD (`PROT_READ`).
#[cfg(unix)]
pub struct SharedMemTelemetryReader {
    ptr: *const BridgeShmPage,
    len: usize,
}

#[cfg(unix)]
unsafe impl Send for SharedMemTelemetryReader {}
#[cfg(unix)]
unsafe impl Sync for SharedMemTelemetryReader {}

#[cfg(unix)]
impl SharedMemTelemetryReader {
    /// Maps an already-open shared-memory FD (does NOT take ownership of `fd`).
    /// Validates backing size >= `BRIDGE_SHM_BYTES` before mapping to prevent `SIGBUS`.
    pub fn map_fd(fd: std::os::unix::io::RawFd) -> Result<Self, String> {
        if fd < 0 {
            return Err("invalid shm fd".into());
        }
        let sz = query_shm_fd_size(fd);
        if sz < BRIDGE_SHM_BYTES {
            return Err(format!(
                "shm fd backing size too small ({sz} < {BRIDGE_SHM_BYTES})"
            ));
        }
        let mapped = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                BRIDGE_SHM_BYTES,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if mapped == libc::MAP_FAILED {
            return Err(format!(
                "mmap(shm) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self {
            ptr: mapped as *const BridgeShmPage,
            len: BRIDGE_SHM_BYTES,
        })
    }

    #[inline]
    fn page(&self) -> &BridgeShmPage {
        unsafe { &*self.ptr }
    }

    pub fn is_valid(&self) -> bool {
        use std::sync::atomic::Ordering;
        let p = self.page();
        p.magic.load(Ordering::Acquire) == BRIDGE_SHM_MAGIC
            && p.abi_ver.load(Ordering::Acquire) == BRIDGE_SHM_ABI_VER
            && p.tel_size.load(Ordering::Acquire) as usize == std::mem::size_of::<FullTelemetry>()
    }

    pub fn is_alive(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.is_valid() && self.page().alive.load(Ordering::Acquire) != 0
    }

    pub fn capture_sample_rate(&self) -> u32 {
        use std::sync::atomic::Ordering;
        if !self.is_valid() {
            return 48_000;
        }
        let sr = self.page().capture_sr.load(Ordering::Relaxed);
        if (8_000..=192_000).contains(&sr) {
            sr
        } else {
            48_000
        }
    }

    pub fn capture_silenced(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.is_valid() && self.page().capture_silenced.load(Ordering::Acquire) != 0
    }

    /// Wait-free seqlock event reader matching `bridge_shm_write_event_locked`.
    pub fn poll_event(&self, last_seq: &mut u32) -> Option<(u32, String)> {
        use std::sync::atomic::{fence, Ordering};
        if !self.is_valid() {
            return None;
        }
        let p = self.page();
        let mut buf = [0u8; 256];
        for _ in 0..8 {
            let s1 = p.event_seq.load(Ordering::Acquire);
            if s1 == 0 || (s1 & 1) != 0 || s1 == *last_seq {
                if (s1 & 1) != 0 {
                    continue;
                }
                return None;
            }
            let kind = p.last_event_kind.load(Ordering::Relaxed);
            let mut len = buf.len();
            for (i, slot) in p.last_event_msg.iter().enumerate() {
                let b = slot.load(Ordering::Relaxed);
                buf[i] = b;
                if b == 0 {
                    len = i;
                    break;
                }
            }
            fence(Ordering::Acquire);
            let s2 = p.event_seq.load(Ordering::Acquire);
            if s1 == s2 {
                *last_seq = s1;
                if kind == 0 && len == 0 {
                    return None;
                }
                let msg = String::from_utf8_lossy(&buf[..len]).into_owned();
                return Some((kind, msg));
            }
        }
        None
    }

    /// Wait-free seqlock read matching `n3k0_host_poll_telemetry`.
    pub fn poll_telemetry(&self, out: &mut FullTelemetry) -> bool {
        use std::sync::atomic::{fence, Ordering};
        if !self.is_valid() {
            return false;
        }
        let p = self.page();
        let prev_seq = out.seq;
        let mut words = [0u32; BRIDGE_TEL_WORDS];
        for _ in 0..8 {
            let s1 = p.tel_seq.load(Ordering::Acquire);
            if s1 == 0 || (s1 & 1) != 0 {
                continue;
            }
            for (dst, src) in words.iter_mut().zip(p.tel_words.iter()) {
                *dst = src.load(Ordering::Relaxed);
            }
            fence(Ordering::Acquire);
            let s2 = p.tel_seq.load(Ordering::Acquire);
            if s1 == s2 {
                let mut snap = FullTelemetry::default();
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        words.as_ptr() as *const u8,
                        (&mut snap as *mut FullTelemetry) as *mut u8,
                        std::mem::size_of::<FullTelemetry>(),
                    );
                }
                if snap.seq == 0 || snap.seq == prev_seq {
                    return false;
                }
                *out = snap;
                return true;
            }
        }
        false
    }
}

#[cfg(unix)]
impl Drop for SharedMemTelemetryReader {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                libc::munmap(self.ptr as *mut libc::c_void, self.len);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::io::AsRawFd;
    use std::sync::atomic::Ordering;

    #[test]
    fn shared_mem_seqlock_roundtrip_and_abi_bounds() {
        let path = std::env::temp_dir().join(format!(
            "n3k0_bridge_shm_test_{}.bin",
            std::process::id()
        ));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("create shm backing file");

        // Truncated (0-byte) FD must be rejected before mmap to prevent SIGBUS
        assert!(SharedMemTelemetryReader::map_fd(file.as_raw_fd()).is_err());

        file.set_len(BRIDGE_SHM_BYTES as u64).expect("set_len");

        let wptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                BRIDGE_SHM_BYTES,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        assert_ne!(wptr, libc::MAP_FAILED);
        let page = unsafe { &*(wptr as *const BridgeShmPage) };
        page.abi_ver.store(BRIDGE_SHM_ABI_VER, Ordering::Release);
        page.tel_size
            .store(std::mem::size_of::<FullTelemetry>() as u32, Ordering::Release);
        page.alive.store(1, Ordering::Release);
        page.capture_sr.store(16_000, Ordering::Release);
        page.capture_silenced.store(0, Ordering::Release);
        page.magic.store(BRIDGE_SHM_MAGIC, Ordering::Release);

        let reader = SharedMemTelemetryReader::map_fd(file.as_raw_fd()).expect("map_fd");
        assert!(reader.is_valid());
        assert!(reader.is_alive());
        assert_eq!(reader.capture_sample_rate(), 16_000);
        assert!(!reader.capture_silenced());

        // Publish coherent telemetry snapshot via seqlock
        let sent = FullTelemetry {
            seq: 42,
            f0_hz: 212.5,
            cur_st: 6.25,
            formant_cur: 1.19,
            ..Default::default()
        };
        let mut raw_words = [0u32; BRIDGE_TEL_WORDS];
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&sent as *const FullTelemetry) as *const u8,
                raw_words.as_mut_ptr() as *mut u8,
                std::mem::size_of::<FullTelemetry>(),
            );
        }
        page.tel_seq.store(1, Ordering::Release);
        for (dst, &v) in page.tel_words.iter().zip(raw_words.iter()) {
            dst.store(v, Ordering::Relaxed);
        }
        page.tel_seq.store(2, Ordering::Release);

        let mut got = FullTelemetry::default();
        assert!(reader.poll_telemetry(&mut got));
        assert_eq!(got.seq, 42);
        assert!((got.f0_hz - 212.5).abs() < 1e-6);
        assert!((got.formant_cur - 1.19).abs() < 1e-6);
        // Same seq does not re-emit
        assert!(!reader.poll_telemetry(&mut got));

        // Publish event via event_seq seqlock
        page.event_seq.store(1, Ordering::Release);
        page.last_event_kind.store(2, Ordering::Relaxed);
        for (i, &b) in b"ready\0".iter().enumerate() {
            page.last_event_msg[i].store(b, Ordering::Relaxed);
        }
        page.event_seq.store(2, Ordering::Release);
        let mut last_ev = 0u32;
        assert_eq!(reader.poll_event(&mut last_ev), Some((2, "ready".to_string())));
        assert_eq!(reader.poll_event(&mut last_ev), None);

        unsafe {
            libc::munmap(wptr, BRIDGE_SHM_BYTES);
        }
        let _ = std::fs::remove_file(&path);
    }
}
