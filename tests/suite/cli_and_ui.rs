//! Version sync across manifests, standalone CLI guards, parallel headless Slint screenshots,
//! and `n3k0vc-ctl` CLI behavior tests.

use std::fs;
use std::process::Command;

use crate::common::{find_workspace_bin, read_cargo_version, repo_root, TempDir};

#[test]
fn version_sync_across_all_manifests() {
    let root = repo_root();
    let ver = read_cargo_version();
    assert_eq!(
        n3k0_studio::config::VERSION,
        ver,
        "config::VERSION must match Cargo.toml workspace version"
    );
    let ver_parts: Vec<u32> = ver.split('.').filter_map(|p| p.parse::<u32>().ok()).collect();
    let expected_ver_code = if ver_parts.len() == 3 {
        ver_parts[0] * 10_000 + ver_parts[1] * 100 + ver_parts[2]
    } else {
        panic!("invalid semver in Cargo.toml: {ver}");
    };
    let checks: [(&str, String); 18] = [
        ("crates/n3k0-engine-sys/Cargo.toml", "version.workspace = true".to_string()),
        ("crates/n3k0-ipc/Cargo.toml", "version.workspace = true".to_string()),
        ("crates/n3k0vc-ctl/Cargo.toml", "version.workspace = true".to_string()),
        ("android/rust/Cargo.toml", format!(r#"version = "{ver}""#)),
        ("android/app/build.gradle.kts", format!(r#"versionName = "{ver}""#)),
        ("android/app/build.gradle.kts", format!("versionCode = {expected_ver_code}")),
        ("CMakeLists.txt", format!("VERSION {ver}")),
        ("plugins/clap/n3k0_clap.c", format!(r#""{ver}""#)),
        ("installer/n3k0vc.iss", format!(r#"AppVersion "{ver}""#)),
        ("packaging/aur/PKGBUILD", format!("pkgver={ver}")),
        ("packaging/scoop/n3k0-voice-changer.json", format!(r#""version": "{ver}""#)),
        (
            "packaging/scoop/n3k0-voice-changer.json",
            format!("v{ver}/n3k0-voice-changer-{ver}-windows-x64.zip"),
        ),
        (
            "packaging/winget/N3K0CH1.N3K0VoiceChanger.yaml",
            format!("PackageVersion: {ver}"),
        ),
        (
            "packaging/winget/N3K0CH1.N3K0VoiceChanger.yaml",
            format!("v{ver}/n3k0-voice-changer-{ver}-windows-x64-setup.exe"),
        ),
        ("README.md", format!("v{ver}")),
        ("CHANGELOG.md", format!("## {ver}")),
        (".github/workflows/build.yml", format!("v{ver}")),
        (".github/ISSUE_TEMPLATE/bug_report.yml", format!("v{ver}")),
    ];
    let in_git = root.join(".git").exists();
    for (rel, needle) in checks {
        let fp = root.join(rel);
        if !fp.exists()
            && !in_git
            && (rel.starts_with("installer/")
                || rel.starts_with("packaging/")
                || rel.starts_with(".github/"))
        {
            continue;
        }
        let txt = fs::read_to_string(&fp)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", fp.display()));
        assert!(
            txt.contains(&needle),
            "{rel} missing expected version marker {needle:?}"
        );
    }

    // Ensure ui/state.slint and ui/mobile/state_mobile.slint have no stale hardcoded version strings
    let state_slint = fs::read_to_string(root.join("ui/state.slint")).expect("read ui/state.slint");
    assert!(
        state_slint.contains(r#"version-label: "";"#),
        "ui/state.slint should keep version-label empty (populated from config::VERSION)"
    );
    let mobile_state = fs::read_to_string(root.join("ui/mobile/state_mobile.slint"))
        .expect("read ui/mobile/state_mobile.slint");
    assert!(
        mobile_state.contains(r#"version-label: "";"#),
        "ui/mobile/state_mobile.slint should keep version-label empty (populated from config::VERSION)"
    );
}

#[cfg(unix)]
#[test]
fn install_sh_desktop_escaping_handles_metacharacters() {
    let root = repo_root();
    let td = TempDir::new("install-esc");
    let tricky_name = r#"n3k0_&a$b%c"d`e\f"#;
    let inst_dir = td.path().join(tricky_name);
    let fake_home = td.path().join("home");
    let fake_xdg = fake_home.join(".local/share");
    fs::create_dir_all(inst_dir.join("assets")).expect("mkdir inst assets");
    fs::create_dir_all(&fake_home).expect("mkdir fake home");
    fs::copy(root.join("install.sh"), inst_dir.join("install.sh")).expect("copy install.sh");
    fs::copy(root.join("assets/icon.svg"), inst_dir.join("assets/icon.svg")).expect("copy icon");
    fs::copy(
        root.join("assets/n3k0-voice-changer.desktop.in"),
        inst_dir.join("assets/n3k0-voice-changer.desktop.in"),
    )
    .expect("copy desktop.in");

    let out = Command::new("bash")
        .arg(inst_dir.join("install.sh"))
        .env("HOME", &fake_home)
        .env("XDG_DATA_HOME", &fake_xdg)
        .output()
        .expect("run install.sh");
    assert!(
        out.status.success(),
        "install.sh failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let desktop = fs::read_to_string(fake_xdg.join("applications/n3k0-voice-changer.desktop"))
        .expect("read generated .desktop");
    let exec_line = desktop
        .lines()
        .find(|l| l.starts_with("Exec="))
        .expect("missing Exec= line in generated .desktop");
    assert!(
        !exec_line.contains("@EXEC@"),
        "awk gsub expanded '&' into '@EXEC@': {exec_line}"
    );
    // Desktop Entry spec two-layer escaping: % -> %%, \ -> \\\\, " -> \\", $ -> \\$, ` -> \\`, & literal
    let expected_fragment = r#"n3k0_&a\\$b%%c\\"d\\`e\\\\f/launch.sh""#;
    assert!(
        exec_line.ends_with(expected_fragment),
        "unexpected Exec= escaping:\n  got:  {exec_line}\n  want suffix: {expected_fragment}"
    );
}

#[cfg(unix)]
#[test]
fn standalone_engine_cli_guards() {
    let engine = repo_root().join("voicechanger_engine");
    if !engine.is_file() {
        if std::env::var("N3K0_REQUIRE_ENGINE").ok().as_deref() == Some("1") {
            panic!(
                "N3K0_REQUIRE_ENGINE=1 is set, but standalone engine binary is missing at {}",
                engine.display()
            );
        }
        eprintln!("SKIP standalone voicechanger_engine binary not built");
        return;
    }
    let out = Command::new(&engine)
        .args([
            "--in",
            "N3K0_VoiceChanger_Mic",
            "--out",
            "N3K0_VoiceChanger_Sink",
            "--mon",
            "N3K0_VoiceChanger_Sink",
            "--set-at",
            "0.5:formant=1.2",
        ])
        .output()
        .expect("run voicechanger_engine");
    assert!(!out.status.success(), "expected non-zero exit for feedback loop guard");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("WARN --set-at is only supported in --offline mode"),
        "missing --set-at warning in stderr:\n{err}"
    );
    assert!(
        err.contains("WARN ignoring monitor device"),
        "missing monitor-self-loop warning in stderr:\n{err}"
    );
    assert!(
        err.contains("ERROR refusing to capture own virtual device"),
        "missing feedback-loop refusal in stderr:\n{err}"
    );
}

fn run_headless_screenshot(tag: &str, args: &[&str]) {
    let app_bin = env!("CARGO_BIN_EXE_n3k0-voice-changer");
    let td = TempDir::new(&format!("shot-{tag}"));
    let out_png = td.path().join(format!("{tag}.png"));
    let out = Command::new(app_bin)
        .current_dir(repo_root())
        .args(args)
        .arg("--screenshot")
        .arg(&out_png)
        .output()
        .expect("run n3k0-voice-changer --screenshot");
    assert!(
        out.status.success(),
        "{tag} screenshot failed (rc={:?}):\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let meta = fs::metadata(&out_png).expect("screenshot png missing");
    assert!(
        meta.len() > 10_000,
        "{tag} screenshot suspiciously small ({} bytes)",
        meta.len()
    );
}

#[test]
fn cli_help_and_version_flags() {
    let app_bin = env!("CARGO_BIN_EXE_n3k0-voice-changer");
    let ver = read_cargo_version();
    let v_out = Command::new(app_bin)
        .arg("--version")
        .output()
        .expect("run n3k0-voice-changer --version");
    assert!(v_out.status.success(), "--version must exit 0");
    let v_str = String::from_utf8_lossy(&v_out.stdout);
    assert!(
        v_str.contains(&ver),
        "--version output must include {ver}: {v_str}"
    );

    let h_out = Command::new(app_bin)
        .arg("--help")
        .output()
        .expect("run n3k0-voice-changer --help");
    assert!(h_out.status.success(), "--help must exit 0");
    let h_str = String::from_utf8_lossy(&h_out.stdout);
    assert!(
        h_str.contains("--screenshot") && h_str.contains("--theme"),
        "--help output missing flags:\n{h_str}"
    );
}

#[test]
fn ctl_live_ipc_roundtrip_and_strict_enum_rejection() {
    let Some(ctl_bin) = find_workspace_bin("n3k0vc-ctl") else {
        if std::env::var("N3K0_REQUIRE_ENGINE").ok().as_deref() == Some("1") {
            panic!("N3K0_REQUIRE_ENGINE=1 is set, but n3k0vc-ctl binary was not built");
        }
        eprintln!("SKIP n3k0vc-ctl binary not built yet");
        return;
    };

    let sock_path = {
        #[cfg(unix)]
        {
            std::env::temp_dir()
                .join(format!("n3k0-it-live-{}.sock", std::process::id()))
                .to_string_lossy()
                .into_owned()
        }
        #[cfg(windows)]
        {
            format!(r"\\.\pipe\n3k0-it-live-{}", std::process::id())
        }
    };
    #[cfg(unix)]
    let _ = fs::remove_file(&sock_path);
    let mut srv = n3k0_ipc::LocalIpcServer::start_at(
        sock_path.clone(),
        std::sync::Arc::new(|| serde_json::json!({ "ok": true, "cmd": "status" })),
        std::sync::Arc::new(|cmd: String| match cmd.parse::<n3k0_ipc::ControlCommand>() {
            Ok(parsed) => (true, format!("cmd:{parsed}")),
            Err(e) => (false, e),
        }),
    )
    .expect("start LocalIpcServer");

    let run = |args: &[&str]| {
        Command::new(&ctl_bin)
            .args(args)
            .env("N3K0_IPC_NAME", &sock_path)
            .output()
            .expect("run n3k0vc-ctl")
    };

    let ok_st = run(&["status"]);
    assert!(ok_st.status.success(), "live status failed: {:?}", ok_st);
    assert!(String::from_utf8_lossy(&ok_st.stdout).contains(r#""cmd":"status""#));

    let ok_bp = run(&["bypass", "on"]);
    assert!(ok_bp.status.success(), "bypass on failed: {:?}", ok_bp);
    assert!(String::from_utf8_lossy(&ok_bp.stdout).contains("cmd:bypass on"));

    let bad_bp = run(&["bypass", "onn"]);
    assert!(
        !bad_bp.status.success(),
        "typo 'bypass onn' must be rejected, not silently toggled!"
    );

    let bad_mode = run(&["mode", "fme"]);
    assert!(
        !bad_mode.status.success(),
        "typo 'mode fme' must be rejected, not silently toggled!"
    );

    srv.stop();
}

#[test]
fn cli_demo_screenshot_smoke() {
    // End-to-end real-binary smoke test for CLI argument parsing + headless PNG output;
    // multi-workspace, multi-theme, modal, and interactive callback coverage lives in
    // `tests/ui_interactive.rs` (in-process MinimalSoftwareWindow, ~10x faster).
    run_headless_screenshot("stage", &["--demo", "--workspace", "0", "--theme", "midnight"]);
}

#[test]
fn ctl_help_and_offline_status() {
    let Some(ctl_bin) = find_workspace_bin("n3k0vc-ctl") else {
        if std::env::var("N3K0_REQUIRE_ENGINE").ok().as_deref() == Some("1") {
            panic!("N3K0_REQUIRE_ENGINE=1 is set, but n3k0vc-ctl binary was not built");
        }
        eprintln!("SKIP n3k0vc-ctl binary not built yet (build with `cargo build --workspace --bins`)");
        return;
    };

    let help = Command::new(&ctl_bin)
        .arg("--help")
        .output()
        .expect("run n3k0vc-ctl --help");
    assert!(help.status.success(), "n3k0vc-ctl --help failed");
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(
        stdout.contains("n3k0vc-ctl status"),
        "unexpected --help output:\n{stdout}"
    );

    let st = Command::new(&ctl_bin)
        .arg("status")
        .env("N3K0_IPC_NAME", format!("n3k0-nonexistent-{}", std::process::id()))
        .output()
        .expect("run n3k0vc-ctl status");
    assert_eq!(st.status.code(), Some(1), "offline status must exit 1");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&st.stdout),
        String::from_utf8_lossy(&st.stderr)
    )
    .to_lowercase();
    assert!(
        combined.contains("not running"),
        "expected 'not running' message, got:\n{combined}"
    );
}

#[cfg(unix)]
#[test]
fn install_linux_sh_checksum_validator_is_strict_and_portable() {
    let script = fs::read_to_string(repo_root().join("install-linux.sh"))
        .expect("read install-linux.sh");
    assert!(
        script.contains("length($1) == 64 && $1 ~ /^[0-9a-fA-F]+$/"),
        "install-linux.sh must use mawk-portable length($1)==64 check (no {{64}} regex interval)"
    );
    let awk_prog = r#"
        NF == 2 && ($2 == a || $2 == "*" a) && length($1) == 64 && $1 ~ /^[0-9a-fA-F]+$/ {
            print tolower($1); c++
        }
        END { if (c != 1) exit 1 }
    "#;
    let asset = "n3k0-voice-changer-linux.tar.gz";
    let hex64 = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    let upper64 = hex64.to_ascii_uppercase();

    let run_awk = |content: &str| -> (bool, String) {
        let mut child = Command::new("awk")
            .args(["-v", &format!("a={asset}"), awk_prog])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn awk");
        use std::io::Write;
        child.stdin.as_mut().unwrap().write_all(content.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string())
    };

    assert_eq!(run_awk(&format!("{hex64}  {asset}\n")), (true, hex64.to_string()));
    assert_eq!(run_awk(&format!("{upper64} *{asset}\n")), (true, hex64.to_string()));
    assert!(!run_awk(&format!("{hex64}  other.tar.gz\n")).0);
    assert!(!run_awk(&format!("{}  {asset}\n", &hex64[..63])).0);
    assert!(!run_awk(&format!("{hex64}0  {asset}\n")).0);
    assert!(!run_awk(&format!("{}z  {asset}\n", &hex64[..63])).0);
    assert!(!run_awk(&format!("{hex64}  {asset}\n{hex64}  {asset}\n")).0);
}
