//! Per-user single-instance lock (`flock` on Unix, `CreateMutexW` on Windows).

#[cfg(unix)]
use std::fs::{self, File};

use crate::config::AppPaths;

pub struct InstanceLock {
    #[cfg(unix)]
    _file: File,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for InstanceLock {}

impl InstanceLock {
    /// Attempt to acquire the per-user single-instance lock.
    /// Returns `Ok(Some(lock))` if acquired, `Ok(None)` if another instance is already running.
    pub fn try_acquire(paths: &AppPaths) -> Result<Option<Self>, String> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let _ = fs::create_dir_all(&paths.config_dir);
            let lock_path = &paths.lock_path;
            let file = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(lock_path)
                .map_err(|e| format!("open instance.lock: {e}"))?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                    || err.raw_os_error() == Some(libc::EAGAIN)
                {
                    return Ok(None);
                }
                return Err(format!("flock failed: {err}"));
            }
            Ok(Some(Self { _file: file }))
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
            use windows_sys::Win32::System::Threading::CreateMutexW;
            let _ = paths;
            let name = format!(
                "Local\\N3K0VoiceChangerSingleInstance-{}",
                n3k0_ipc::default_ipc_base()
            );
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let h = unsafe { CreateMutexW(std::ptr::null(), 1, wide.as_ptr()) };
            if h.is_null() {
                return Err("CreateMutexW failed".into());
            }
            let last_err = unsafe { GetLastError() };
            if last_err == ERROR_ALREADY_EXISTS {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
                return Ok(None);
            }
            Ok(Some(Self { handle: h }))
        }
    }
}

#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}
