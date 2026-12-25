//! Isolated live PipeWire GUI + IPC smoke test (`cargo test --test suite live_pipewire -- --ignored`).
//! Never touches the user's real microphone or active virtual mic nodes; cleans up all spawned
//! processes via RAII drop guards even on assertion failure.

#[cfg(unix)]
#[test]
#[ignore = "requires a live desktop PipeWire session (`pw-loopback` + `pactl`)"]
fn live_pipewire_gui_and_ipc_smoke() {
    use std::fs;
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::Value;

    use crate::common::{find_workspace_bin, repo_root, TempDir};

    struct ChildGuard(Option<Child>);
    impl ChildGuard {
        fn new(c: Child) -> Self {
            Self(Some(c))
        }
        fn as_mut(&mut self) -> &mut Child {
            self.0.as_mut().unwrap()
        }
        fn terminate_and_wait(&mut self, timeout: Duration) -> Option<i32> {
            let mut child = self.0.take()?;
            if let Ok(Some(st)) = child.try_wait() {
                return st.code();
            }
            unsafe {
                libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
            }
            let dl = Instant::now() + timeout;
            while Instant::now() < dl {
                if let Ok(Some(st)) = child.try_wait() {
                    return st.code();
                }
                thread::sleep(Duration::from_millis(25));
            }
            let _ = child.kill();
            child.wait().ok().and_then(|s| s.code())
        }
    }
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.terminate_and_wait(Duration::from_secs(2));
        }
    }

    for tool in ["pw-loopback", "pactl"] {
        let ok = Command::new("sh")
            .args(["-c", &format!("command -v {tool} >/dev/null 2>&1")])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "missing required PipeWire tool: {tool}");
    }

    let app_bin = env!("CARGO_BIN_EXE_n3k0-voice-changer");
    let ctl_bin = find_workspace_bin("n3k0vc-ctl")
        .expect("n3k0vc-ctl binary not found — run `cargo build --workspace --bins` first");

    let tmp = TempDir::new("live-smoke");
    let pid = std::process::id();
    let prefix = format!("N3K0_Smoke_{pid}");
    let ipc_name = format!("n3k0-smoke-{pid}");
    let dummy_base = format!("{prefix}_DummyIn");
    let dummy_src = format!("{dummy_base}_Src");
    let vmic_name = format!("{prefix}_Mic");

    let cfg_dir = tmp.path().join("cfg").join("n3k0-voice-changer");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("config.json"),
        serde_json::json!({
            "first_run_done": true,
            "input_device": dummy_src,
            "tray": false,
            "global_hotkeys": false,
        })
        .to_string()
            + "\n",
    )
    .unwrap();

    let mut dummy = ChildGuard::new(
        Command::new("pw-loopback")
            .args([
                "-n",
                &dummy_base,
                "--capture-props",
                &format!(
                    "media.class=Audio/Sink node.name={dummy_base}_Sink node.description=\"N3K0 Smoke Dummy In\" audio.position=[FL FR] priority.session=0 priority.driver=0"
                ),
                "--playback-props",
                &format!(
                    "media.class=Audio/Source node.name={dummy_src} node.description=\"N3K0 Smoke Dummy Mic\" audio.position=[FL FR] priority.session=0 priority.driver=0"
                ),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn pw-loopback"),
    );

    let pactl_sources = || -> String {
        let out = Command::new("pactl")
            .args(["list", "short", "sources"])
            .stderr(Stdio::null())
            .output()
            .expect("run pactl");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    let dl = Instant::now() + Duration::from_secs(3);
    let mut ready = false;
    while Instant::now() < dl && dummy.as_mut().try_wait().unwrap().is_none() {
        let out = pactl_sources();
        if out.lines().any(|ln| ln.split('\t').nth(1) == Some(dummy_src.as_str())) {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "isolated dummy mic '{dummy_src}' failed to register in PipeWire");

    let app_log_path = tmp.path().join("app.log");
    let app_log_out = fs::File::create(&app_log_path).expect("create app.log");
    let app_log_err = app_log_out.try_clone().expect("clone app.log");
    let mut app = ChildGuard::new(
        Command::new(app_bin)
            .current_dir(repo_root())
            .env("XDG_CONFIG_HOME", tmp.path().join("cfg"))
            .env("XDG_DATA_HOME", tmp.path().join("data"))
            .env("N3K0_IPC_NAME", &ipc_name)
            .env("N3K0_VIRTUAL_PREFIX", &prefix)
            .stdout(Stdio::from(app_log_out))
            .stderr(Stdio::from(app_log_err))
            .spawn()
            .expect("spawn n3k0-voice-changer"),
    );

    let run_ctl = |args: &[&str]| -> (Option<i32>, Value) {
        let out = Command::new(&ctl_bin)
            .args(args)
            .env("XDG_CONFIG_HOME", tmp.path().join("cfg"))
            .env("XDG_DATA_HOME", tmp.path().join("data"))
            .env("N3K0_IPC_NAME", &ipc_name)
            .env("N3K0_VIRTUAL_PREFIX", &prefix)
            .output()
            .expect("run n3k0vc-ctl");
        let txt = String::from_utf8_lossy(&out.stdout);
        let val = serde_json::from_str::<Value>(txt.trim()).unwrap_or(Value::Null);
        (out.status.code(), val)
    };

    // Wait for IPC readiness
    let dl = Instant::now() + Duration::from_secs(6);
    let mut st = Value::Null;
    while Instant::now() < dl && app.as_mut().try_wait().unwrap().is_none() {
        let (rc, v) = run_ctl(&["status"]);
        if rc == Some(0) && !v.is_null() {
            st = v;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        st.get("version").is_some(),
        "IPC unreachable (status={st})\napp.log:\n{}",
        fs::read_to_string(&app_log_path).unwrap_or_default()
    );

    // Start live engine
    assert_eq!(run_ctl(&["start"]).0, Some(0));
    let dl = Instant::now() + Duration::from_secs(5);
    let mut live = false;
    while Instant::now() < dl && app.as_mut().try_wait().unwrap().is_none() {
        let (rc, v) = run_ctl(&["status"]);
        if rc == Some(0) && v.get("live").and_then(|b| b.as_bool()) == Some(true) {
            live = true;
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }
    assert!(live, "engine failed to go live");

    let sources = pactl_sources();
    assert!(
        sources.contains(&vmic_name),
        "isolated virtual mic '{vmic_name}' not found in PipeWire sources"
    );

    // Live preset, bypass, mute, mode switch, stop
    assert_eq!(run_ctl(&["preset", "Strong"]).0, Some(0));
    assert_eq!(run_ctl(&["bypass", "on"]).0, Some(0));
    assert_eq!(run_ctl(&["mute", "on"]).0, Some(0));
    assert_eq!(run_ctl(&["mode", "masc"]).0, Some(0));
    let (rc2, st2) = run_ctl(&["status"]);
    assert_eq!(rc2, Some(0));
    assert_eq!(st2.get("mode").and_then(|s| s.as_str()), Some("Masculine"));
    assert_eq!(st2.get("bypass").and_then(|b| b.as_bool()), Some(true));
    assert_eq!(st2.get("muted").and_then(|b| b.as_bool()), Some(true));

    assert_eq!(run_ctl(&["mode", "fem"]).0, Some(0));
    assert_eq!(run_ctl(&["bypass", "off"]).0, Some(0));
    assert_eq!(run_ctl(&["mute", "off"]).0, Some(0));
    assert_eq!(run_ctl(&["stop"]).0, Some(0));
    let dl = Instant::now() + Duration::from_secs(3);
    let mut stopped = false;
    while Instant::now() < dl && app.as_mut().try_wait().unwrap().is_none() {
        let (rc3, st3) = run_ctl(&["status"]);
        if rc3 == Some(0) && st3.get("live").and_then(|b| b.as_bool()) == Some(false) {
            stopped = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(stopped, "engine failed to report live=false after stop");

    let exit_code = app.terminate_and_wait(Duration::from_secs(5));
    assert_eq!(exit_code, Some(0), "clean SIGTERM shutdown failed (exit={exit_code:?})");

    let dl = Instant::now() + Duration::from_secs(3);
    let mut vmic_gone = false;
    while Instant::now() < dl {
        if !pactl_sources().contains(&vmic_name) {
            vmic_gone = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(vmic_gone, "leaked virtual mic '{vmic_name}' after exit");
    drop(dummy);
}
