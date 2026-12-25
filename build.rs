use std::env;
use std::path::PathBuf;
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

fn parse_c_sources_env(path: &std::path::Path) -> std::collections::BTreeMap<String, Vec<String>> {
    let txt = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let mut map = std::collections::BTreeMap::new();
    for line in txt.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let unquoted = v.trim().trim_matches('"');
            let items: Vec<String> = unquoted
                .split_whitespace()
                .map(ToString::to_string)
                .collect();
            map.insert(k.trim().to_string(), items);
        }
    }
    map
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        panic!(
            "MSVC target is not supported for N3K0's C11 engine (uses GNU11/pthreads). \
             Build with the Windows GNU/MSYS2 UCRT64 target (`x86_64-pc-windows-gnu`)."
        );
    }

    // Watch C/C++ engine manifest, headers, and Slint UI files
    for rel in [
        "scripts/c_sources.env",
        "voicechanger_engine.c",
        "third_party/miniaudio.h",
        "third_party/ort/onnxruntime_c_api.h",
        "third_party/ort/onnxruntime_error_code.h",
        "third_party/ort/onnxruntime_ep_c_api.h",
        "third_party/ort/onnxruntime_ep_device_ep_metadata_keys.h",
        "src/n3k0_params.h",
        "src/n3k0_log.h",
        "src/n3k0_dsp.h",
        "src/n3k0_neural.h",
        "src/n3k0_neural.c",
        "src/n3k0_engine_internal.h",
        "src/n3k0_dsp_core.c",
        "src/n3k0_session.h",
        "src/n3k0_session.c",
        "src/n3k0_linux_audio.h",
        "src/n3k0_linux_audio.c",
        "src/n3k0_win_audio.h",
        "src/n3k0_win_audio.c",
        "src/n3k0_miniaudio.c",
        "src/n3k0_engine_api.h",
        "src/n3k0_engine_api.c",
        "src/neural_polish.h",
        "src/aec_win.h",
        "src/aec_win.cpp",
        "src/dsp_math.h",
        "src/psola.h",
        "src/cepstral.h",
        "src/source_filter.h",
        "src/denoise.h",
        "src/gtcrn_denoise.h",
        "src/trackers.h",
        "src/rt_ring.h",
        "src/ort_shared.h",
        "src/rvc_engine.h",
        "src/linux_audio.h",
        "ui/main.slint",
        "ui/theme.slint",
        "ui/state.slint",
        "ui/components.slint",
        "ui/stage.slint",
        "ui/studio.slint",
        "ui/persona.slint",
        "ui/coach.slint",
        "ui/test_lab.slint",
        "ui/system.slint",
        "ui/dialogs.slint",
        "ui/hud.slint",
    ] {
        println!("cargo:rerun-if-changed={rel}");
    }
    println!("cargo:rerun-if-env-changed=REQUIRE_AEC");
    println!("cargo:rerun-if-env-changed=N3K0_MARCH_V2");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_ALLOW_CROSS");

    // 1. Compile battle-tested modular C11 in-process engine library from canonical `scripts/c_sources.env`
    let src_manifest = parse_c_sources_env(&manifest_dir.join("scripts/c_sources.env"));
    for srcs in src_manifest.values() {
        for rel in srcs {
            println!("cargo:rerun-if-changed={rel}");
        }
    }
    let mut c_build = cc::Build::new();
    for key in [
        "N3K0_DSP_CORE_SRCS",
        "N3K0_NEURAL_SRCS",
        "N3K0_SESSION_SRCS",
        "N3K0_API_SRCS",
    ] {
        for rel in src_manifest
            .get(key)
            .unwrap_or_else(|| panic!("missing {key} in scripts/c_sources.env"))
        {
            c_build.file(manifest_dir.join(rel));
        }
    }
    let plat_key = if target_os == "windows" {
        "N3K0_WIN_SRCS"
    } else {
        "N3K0_LINUX_SRCS"
    };
    for rel in src_manifest
        .get(plat_key)
        .unwrap_or_else(|| panic!("missing {plat_key} in scripts/c_sources.env"))
    {
        c_build.file(manifest_dir.join(rel));
    }
    c_build
        .include(&manifest_dir)
        .opt_level(3)
        .flag_if_supported("-std=gnu11")
        .flag_if_supported("-ftree-vectorize")
        .flag_if_supported("-Wall")
        .flag_if_supported("-Wextra")
        .flag_if_supported("-Wno-unused-parameter");
    if env::var("N3K0_MARCH_V2").unwrap_or_default() == "1" && target_arch == "x86_64" {
        c_build.flag_if_supported("-march=x86-64-v2");
    }
    let third_party = manifest_dir.join("third_party");
    if c_build.get_compiler().is_like_gnu() || c_build.get_compiler().is_like_clang() {
        c_build.flag("-isystem").flag(&third_party);
    } else {
        c_build.include(&third_party);
    }

    let mut win_aec_flags: Option<(Vec<String>, Vec<String>)> = None;
    if target_os == "windows" {
        c_build.define("WIN32_LEAN_AND_MEAN", None);
        let require_aec = env::var("REQUIRE_AEC").unwrap_or_default() == "1";
        let allow_pkg_config = host == target
            || env::var_os("PKG_CONFIG").is_some()
            || env::var("PKG_CONFIG_ALLOW_CROSS").unwrap_or_default() == "1";
        let pkg_cfg_bin = env::var("PKG_CONFIG").unwrap_or_else(|_| "pkg-config".to_string());
        if allow_pkg_config {
            let aec_cflags = Command::new(&pkg_cfg_bin)
                .args(["--cflags", "webrtc-audio-processing-1"])
                .output();
            let aec_libs = Command::new(&pkg_cfg_bin)
                .args(["--libs", "webrtc-audio-processing-1"])
                .output();
            match (aec_cflags, aec_libs) {
                (Ok(cf), Ok(lf)) if cf.status.success() && lf.status.success() => {
                    c_build.define("N3K0_HAVE_AEC", "1");
                    let cflags: Vec<String> = String::from_utf8_lossy(&cf.stdout)
                        .split_whitespace()
                        .map(str::to_string)
                        .collect();
                    let libs: Vec<String> = String::from_utf8_lossy(&lf.stdout)
                        .split_whitespace()
                        .map(str::to_string)
                        .collect();
                    win_aec_flags = Some((cflags, libs));
                }
                _ => {
                    if require_aec {
                        panic!("REQUIRE_AEC=1 but {pkg_cfg_bin} could not find webrtc-audio-processing-1");
                    }
                }
            }
        } else if require_aec {
            panic!("REQUIRE_AEC=1 during cross-compilation requires PKG_CONFIG or PKG_CONFIG_ALLOW_CROSS=1");
        }
    }

    c_build.compile("n3k0_engine_api");

    if let Some((cflags, libs)) = win_aec_flags {
        let mut cpp_build = cc::Build::new();
        cpp_build.cpp(true).cpp_link_stdlib(None);
        for rel in src_manifest
            .get("N3K0_WIN_AEC_SRCS")
            .unwrap_or_else(|| panic!("missing N3K0_WIN_AEC_SRCS in scripts/c_sources.env"))
        {
            cpp_build.file(manifest_dir.join(rel));
        }
        cpp_build
            .include(&manifest_dir)
            .opt_level(3)
            .flag_if_supported("-std=c++17");
        if env::var("N3K0_MARCH_V2").unwrap_or_default() == "1" && target_arch == "x86_64" {
            cpp_build.flag_if_supported("-march=x86-64-v2");
        }
        for tok in &cflags {
            if let Some(inc) = tok.strip_prefix("-I") {
                cpp_build.flag("-isystem").flag(inc);
            } else {
                cpp_build.flag(tok);
            }
        }
        cpp_build.compile("n3k0_aec_win");

        for tok in &libs {
            if let Some(dir) = tok.strip_prefix("-L") {
                println!("cargo:rustc-link-search=native={dir}");
            } else if let Some(lib) = tok.strip_prefix("-l") {
                println!("cargo:rustc-link-lib={lib}");
            }
        }
        println!("cargo:rustc-link-lib=stdc++");
    }

    if target_os == "windows" {
        for lib in ["ole32", "winmm", "ksuser", "shell32", "uuid", "pthread"] {
            println!("cargo:rustc-link-lib={lib}");
        }
        // Embed assets/icon.ico + VS_VERSION_INFO + Per-Monitor DPI v2 / asInvoker manifest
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
                for wr in ["windres", "x86_64-w64-mingw32-windres"] {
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
    } else if target_os == "linux" {
        for lib in ["dl", "m", "pthread"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }

    // 2. Compile Slint declarative Studio UI
    let ui_main = manifest_dir.join("ui/main.slint");
    if ui_main.exists() {
        slint_build::compile(&ui_main).expect("failed to compile ui/main.slint");
    }
}
