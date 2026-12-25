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
    let checks: [(&str, String); 12] = [
        ("crates/n3k0-ipc/Cargo.toml", "version.workspace = true".to_string()),
        ("crates/n3k0vc-ctl/Cargo.toml", "version.workspace = true".to_string()),
        ("CMakeLists.txt", format!("VERSION {ver}")),
        ("plugins/clap/n3k0_clap.c", format!(r#""{ver}""#)),
        ("installer/n3k0vc.iss", format!(r#"AppVersion "{ver}""#)),
        ("packaging/aur/PKGBUILD", format!("pkgver={ver}")),
        ("packaging/scoop/n3k0-voice-changer.json", format!(r#""version": "{ver}""#)),
        (
            "packaging/winget/N3K0CH1.N3K0VoiceChanger.yaml",
            format!("PackageVersion: {ver}"),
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
fn headless_screenshot_stage_midnight() {
    run_headless_screenshot("stage", &["--demo", "--workspace", "0", "--theme", "midnight"]);
}

#[test]
fn headless_screenshot_studio_daylight() {
    run_headless_screenshot("studio", &["--demo", "--workspace", "1", "--theme", "daylight"]);
}

#[test]
fn headless_screenshot_compact_high_contrast() {
    run_headless_screenshot("compact", &["--demo", "--compact", "--theme", "high_contrast"]);
}

#[test]
fn headless_screenshot_wizard_modal() {
    run_headless_screenshot("wizard", &["--demo", "--modal", "wizard"]);
}

#[test]
fn headless_screenshot_persona_workspace() {
    run_headless_screenshot("persona", &["--demo", "--workspace", "2", "--theme", "midnight"]);
}

#[test]
fn headless_screenshot_coach_workspace() {
    run_headless_screenshot("coach", &["--demo", "--workspace", "3", "--theme", "oled"]);
}

#[test]
fn headless_screenshot_lab_workspace() {
    run_headless_screenshot("lab", &["--demo", "--workspace", "4", "--theme", "abyss"]);
}

#[test]
fn headless_screenshot_system_workspace() {
    run_headless_screenshot("system", &["--demo", "--workspace", "5", "--theme", "midnight"]);
}

#[test]
fn headless_screenshot_calib_and_diag_modals() {
    run_headless_screenshot("calib", &["--demo", "--compact", "--modal", "calib"]);
    run_headless_screenshot("diag", &["--demo", "--compact", "--modal", "diag"]);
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
