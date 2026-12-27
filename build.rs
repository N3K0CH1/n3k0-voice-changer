use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn render_win_manifest(ver_quad: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="{ver_quad}" processorArchitecture="*" name="N3K0CH1.N3K0VoiceChanger" type="win32"/>
  <description>N3K0 Voice Changer — Real-Time Voice Feminization &amp; Masculinization Studio</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#
    )
}

fn render_win_rc(ver: &str, ver_quad: &str, ver_commas: &str) -> String {
    format!(
        r#"1 ICON "n3k0_icon.ico"
1 24 "n3k0.manifest"

1 VERSIONINFO
FILEVERSION {ver_commas}
PRODUCTVERSION {ver_commas}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "N3K0CH1\0"
      VALUE "FileDescription", "N3K0 Voice Changer\0"
      VALUE "FileVersion", "{ver_quad}\0"
      VALUE "InternalName", "n3k0-voice-changer\0"
      VALUE "LegalCopyright", "GPL-3.0-or-later\0"
      VALUE "OriginalFilename", "N3K0VoiceChanger.exe\0"
      VALUE "ProductName", "N3K0 Voice Changer\0"
      VALUE "ProductVersion", "{ver}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    )
}

include!("scripts/tokens_codegen.rs");

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    // Watch ONLY Slint UI files, shared token codegen & Windows icon resources
    // (C11/C++ build is isolated in crates/n3k0-engine-sys)
    println!("cargo:rerun-if-changed=scripts/tokens_codegen.rs");
    watch_dir_recursive(&manifest_dir.join("ui"), "slint");
    println!("cargo:rerun-if-env-changed=WINDRES");

    if target_os == "windows" {
        let icon = manifest_dir.join("assets/icon.ico");
        println!("cargo:rerun-if-changed=assets/icon.ico");
        if icon.is_file() {
            let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
            let ico_local = out_dir.join("n3k0_icon.ico");
            let manifest_path = out_dir.join("n3k0.manifest");
            let rc_path = out_dir.join("n3k0_icon.rc");
            let res_obj = out_dir.join("n3k0_icon.o");
            let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
            let mut nums = pkg_ver
                .split(|c: char| !c.is_ascii_digit())
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<u16>().ok());
            let maj = nums.next().unwrap_or(0);
            let min = nums.next().unwrap_or(0);
            let pat = nums.next().unwrap_or(0);
            let ver_quad = format!("{maj}.{min}.{pat}.0");
            let ver_commas = format!("{maj},{min},{pat},0");
            let win_manifest = render_win_manifest(&ver_quad);
            let win_rc = render_win_rc(&pkg_ver, &ver_quad, &ver_commas);
            let mut embedded = false;
            if std::fs::copy(&icon, &ico_local).is_ok()
                && std::fs::write(&manifest_path, &win_manifest).is_ok()
                && std::fs::write(&rc_path, &win_rc).is_ok()
            {
                let host = env::var("HOST").unwrap_or_default();
                let target = env::var("TARGET").unwrap_or_default();
                let mut wr_candidates: Vec<String> = Vec::new();
                if let Ok(explicit) = env::var("WINDRES") {
                    if !explicit.trim().is_empty() {
                        wr_candidates.push(explicit);
                    }
                }
                let arch_wr = format!("{target_arch}-w64-mingw32-windres");
                if host != target {
                    wr_candidates.push(arch_wr);
                } else {
                    wr_candidates.push("windres".to_string());
                    wr_candidates.push(arch_wr);
                }
                for wr in &wr_candidates {
                    if let Ok(st) = Command::new(wr)
                        .current_dir(&out_dir)
                        .args(["--use-temp-file", "-i", "n3k0_icon.rc", "-O", "coff", "-o", "n3k0_icon.o"])
                        .status()
                    {
                        if st.success() {
                            println!("cargo:rustc-link-arg-bin=n3k0-voice-changer={}", res_obj.display());
                            embedded = true;
                            break;
                        }
                    }
                }
            }
            if !embedded {
                println!("cargo:warning=Could not embed Windows resources via windres; Windows exe will lack icon/manifest/version info.");
            }
        }
    }

    // Generate Optical Kinetic design tokens (`tokens.toml` -> Slint + Rust) & compile Slint UI
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set by Cargo"));
    generate_design_tokens(&manifest_dir, &out_dir);

    let ui_main = manifest_dir.join("ui/main.slint");
    if ui_main.exists() {
        let config = slint_build::CompilerConfiguration::new()
            .with_include_paths(vec![out_dir]);
        slint_build::compile_with_config(&ui_main, config)
            .expect("failed to compile ui/main.slint");
    }
}
