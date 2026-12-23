use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_default();

    if target_os == "windows" && target_env == "msvc" {
        panic!(
            "MSVC target is not supported for N3K0's C11 engine (uses GNU11/pthreads). \
             Build with the Windows GNU/MSYS2 UCRT64 target (`x86_64-pc-windows-gnu`)."
        );
    }

    // Watch C/C++ engine and Slint UI files
    for rel in [
        "voicechanger_engine.c",
        "neural_polish.h",
        "aec_win.h",
        "aec_win.cpp",
        "src/n3k0_engine_api.h",
        "src/n3k0_engine_api.c",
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
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_ALLOW_CROSS");

    // 1. Compile battle-tested C11 in-process engine library
    let mut c_build = cc::Build::new();
    c_build
        .file(manifest_dir.join("src/n3k0_engine_api.c"))
        .include(&manifest_dir)
        .opt_level(3)
        .flag_if_supported("-std=gnu11")
        .flag_if_supported("-ftree-vectorize")
        .flag_if_supported("-Wall")
        .flag_if_supported("-Wextra")
        .flag_if_supported("-Wno-unused-parameter");
    let third_party = manifest_dir.join("third_party");
    if c_build.get_compiler().is_like_gnu() || c_build.get_compiler().is_like_clang() {
        c_build.flag("-isystem").flag(&third_party);
    } else {
        c_build.include(&third_party);
    }

    let mut win_aec_flags: Option<(Vec<String>, Vec<String>)> = None;
    if target_os == "windows" {
        c_build.define("WIN32_LEAN_AND_MEAN", None);
        // Detect WebRTC AEC3 via pkg-config in MSYS2 UCRT64 (define BEFORE compiling C,
        // but link libn3k0_aec_win.a + webrtc libs AFTER libn3k0_engine_api.a for GNU ld!).
        // Never invoke bare host pkg-config during cross-compilation unless explicitly opted in.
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
        cpp_build
            .cpp(true)
            .cpp_link_stdlib(None)
            .file(manifest_dir.join("aec_win.cpp"))
            .include(&manifest_dir)
            .opt_level(3)
            .flag_if_supported("-std=c++17");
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
        // Embed assets/icon.ico into the Windows GUI binary for Explorer/Taskbar/Start Menu
        let icon = manifest_dir.join("assets/icon.ico");
        println!("cargo:rerun-if-changed=assets/icon.ico");
        if icon.is_file() {
            let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
            let ico_local = out_dir.join("n3k0_icon.ico");
            let rc_path = out_dir.join("n3k0_icon.rc");
            let res_obj = out_dir.join("n3k0_icon.o");
            let mut embedded = false;
            if std::fs::copy(&icon, &ico_local).is_ok()
                && std::fs::write(&rc_path, "1 ICON \"n3k0_icon.ico\"\n").is_ok()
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
                println!("cargo:warning=Could not embed assets/icon.ico via windres; Windows exe will lack an embedded icon.");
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
