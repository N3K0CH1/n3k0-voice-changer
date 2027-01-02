//! Shared OS utilities & background task primitives:
//! - `CancellableTask`: bounded-join cancellable worker thread (shared by `BaseModelDownloader`
//!   and `VbCableInstaller`)
//! - `UnixWakeRead` / `UnixWakeWrite`: RAII non-blocking `O_CLOEXEC` wakeup pipe for `poll(-1)` loops
//! - `open_folder_in_os`: cross-platform file-explorer launcher

use std::fs;
use std::path::Path;
#[cfg(not(target_os = "windows"))]
use std::process::Stdio;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Reusable cancellable background task handle with bounded `Condvar` join on shutdown.
pub struct CancellableTask {
    cancel_flag: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    done: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl CancellableTask {
    /// Spawns a named worker thread receiving `&AtomicBool` cancellation flag.
    /// Guarantees via an RAII `Drop` guard that `running` is cleared and the `done`
    /// `Condvar` is notified even if `work` or `on_done` panics. `running` is cleared
    /// *before* invoking `on_done` so completion callbacks observe `!is_running()`.
    /// If thread creation fails, `on_spawn_err` is invoked synchronously.
    pub fn spawn<T, F, D, E>(thread_name: &str, work: F, on_done: D, on_spawn_err: E) -> Self
    where
        T: Send + 'static,
        F: FnOnce(Arc<AtomicBool>) -> T + Send + 'static,
        D: FnOnce(T) + Send + 'static,
        E: FnOnce(std::io::Error),
    {
        struct FinishGuard {
            running: Arc<AtomicBool>,
            done: Arc<(Mutex<bool>, Condvar)>,
        }
        impl Drop for FinishGuard {
            fn drop(&mut self) {
                self.running.store(false, Ordering::SeqCst);
                let (lk, cv) = &*self.done;
                let mut g = match lk.lock() {
                    Ok(g) => g,
                    Err(e) => e.into_inner(),
                };
                *g = true;
                cv.notify_all();
            }
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));
        let done = Arc::new((Mutex::new(false), Condvar::new()));

        let c_bg = cancel_flag.clone();
        let r_bg = running.clone();
        let done_bg = done.clone();

        let thread = match thread::Builder::new().name(thread_name.into()).spawn(move || {
            let _guard = FinishGuard {
                running: r_bg.clone(),
                done: done_bg,
            };
            let result = work(c_bg);
            r_bg.store(false, Ordering::SeqCst);
            on_done(result);
        }) {
            Ok(h) => Some(h),
            Err(e) => {
                running.store(false, Ordering::SeqCst);
                if let Ok(mut g) = done.0.lock() {
                    *g = true;
                }
                on_spawn_err(e);
                None
            }
        };

        Self {
            cancel_flag,
            running,
            done,
            thread,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    /// Cancels and waits up to `timeout` for completion, detaching cleanly if blocked on OS I/O.
    pub fn join_timeout(&mut self, timeout: Duration) {
        self.cancel();
        let Some(th) = self.thread.take() else {
            return;
        };
        let (lk, cv) = &*self.done;
        let deadline = Instant::now() + timeout;
        let finished = if let Ok(mut g) = lk.lock() {
            while !*g {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                match cv.wait_timeout(g, rem) {
                    Ok((ng, _)) => g = ng,
                    Err(e) => {
                        g = e.into_inner().0;
                        break;
                    }
                }
            }
            *g
        } else {
            false
        };
        if finished {
            let _ = th.join();
        }
    }
}

impl Drop for CancellableTask {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Cross-platform OS file explorer launcher (`explorer` on Windows, `xdg-open` on Linux).
pub fn open_folder_in_os(dir: &Path) -> Result<(), String> {
    let _ = fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    let res = Command::new("explorer").arg(dir).spawn();
    #[cfg(not(target_os = "windows"))]
    let res = Command::new("xdg-open")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match res {
        Ok(mut child) => {
            thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => Err(format!("Could not open folder: {e}")),
    }
}

#[cfg(unix)]
pub struct UnixWakeRead {
    fd: std::os::unix::io::RawFd,
}

#[cfg(unix)]
pub struct UnixWakeWrite {
    fd: std::os::unix::io::RawFd,
}

#[cfg(unix)]
impl UnixWakeRead {
    pub fn as_raw_fd(&self) -> std::os::unix::io::RawFd {
        self.fd
    }

    pub fn drain(&self) {
        let mut buf = [0u8; 32];
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

#[cfg(unix)]
impl Drop for UnixWakeRead {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
            self.fd = -1;
        }
    }
}

#[cfg(unix)]
impl UnixWakeWrite {
    pub fn wake(&self) {
        if self.fd >= 0 {
            let b: u8 = 1;
            loop {
                let rc = unsafe {
                    libc::write(self.fd, &b as *const u8 as *const libc::c_void, 1)
                };
                if rc < 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                }
                break;
            }
        }
    }

    /// Writes a wake byte (retrying `EINTR`) and closes the write end immediately so `POLLHUP`
    /// guarantees any blocking `poll(-1)` on the read end wakes before `JoinHandle::join()`.
    pub fn wake_and_close(&mut self) {
        self.wake();
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
            self.fd = -1;
        }
    }
}

#[cfg(unix)]
impl Drop for UnixWakeWrite {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
            self.fd = -1;
        }
    }
}

/// Creates a non-blocking, close-on-exec Unix pipe pair for zero-polling `poll(-1)` wakeups.
#[cfg(unix)]
pub fn unix_wake_pipe() -> std::io::Result<(UnixWakeRead, UnixWakeWrite)> {
    let mut fds = [-1i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    unsafe {
        for fd in fds {
            let fl = libc::fcntl(fd, libc::F_GETFL);
            if fl >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
            }
            let cl = libc::fcntl(fd, libc::F_GETFD);
            if cl >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFD, cl | libc::FD_CLOEXEC);
            }
        }
    }
    Ok((UnixWakeRead { fd: fds[0] }, UnixWakeWrite { fd: fds[1] }))
}
