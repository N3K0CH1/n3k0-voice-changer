use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn parse_c_sources_env(path: &Path) -> BTreeMap<String, Vec<String>> {
    let txt = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let mut map = BTreeMap::new();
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
    let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = crate_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/n3k0-engine-sys must live two levels below workspace root")
        .to_path_buf();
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

    // Watch ONLY C/C++ engine manifest, sources, and headers (never ui/*.slint, tokens.toml, or CLI-only voicechanger_engine.c)
    for rel in [
        "scripts/c_sources.env",
        "third_party/miniaudio.h",
        "third_party/ort/onnxruntime_c_api.h",
        "third_party/ort/onnxruntime_error_code.h",
        "third_party/ort/onnxruntime_ep_c_api.h",
        "third_party/ort/onnxruntime_ep_device_ep_metadata_keys.h",
        "src/n3k0_params.h",
        "src/n3k0_log.h",
        "src/n3k0_wake.h",
        "src/n3k0_dsp.h",
        "src/n3k0_neural.h",
        "src/n3k0_neural.c",
        "src/n3k0_engine_internal.h",
        "src/n3k0_dsp_core.c",
        "src/n3k0_session.h",
        "src/n3k0_session.c",
        "src/n3k0_linux_audio.h",
        "src/n3k0_linux_audio.c",
        "src/n3k0_android_audio.h",
        "src/n3k0_android_audio.c",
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
        "src/meanvc2_engine.h",
        "src/pcnsf_engine.h",
        "src/seedvc_engine.h",
        "src/linux_audio.h",
    ] {
        println!("cargo:rerun-if-changed={}", repo_root.join(rel).display());
    }
    println!("cargo:rerun-if-env-changed=REQUIRE_AEC");
    println!("cargo:rerun-if-env-changed=N3K0_MARCH_V2");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_ALLOW_CROSS");

    let src_manifest = parse_c_sources_env(&repo_root.join("scripts/c_sources.env"));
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
            c_build.file(repo_root.join(rel));
        }
    }
    let plat_key = if target_os == "windows" {
        "N3K0_WIN_SRCS"
    } else if target_os == "android" {
        "N3K0_ANDROID_SRCS"
    } else {
        "N3K0_LINUX_SRCS"
    };
    for rel in src_manifest
        .get(plat_key)
        .unwrap_or_else(|| panic!("missing {plat_key} in scripts/c_sources.env"))
    {
        c_build.file(repo_root.join(rel));
    }

    c_build
        .include(&repo_root)
        .opt_level(3)
        .flag_if_supported("-std=gnu11")
        .flag_if_supported("-ftree-vectorize")
        .flag_if_supported("-Wall")
        .flag_if_supported("-Wextra")
        .flag_if_supported("-Wundef")
        .flag_if_supported("-Wstrict-prototypes")
        .flag_if_supported("-Wno-unused-parameter");
    if env::var("N3K0_MARCH_V2").unwrap_or_default() == "1" && target_arch == "x86_64" {
        c_build.flag_if_supported("-march=x86-64-v2");
    }
    let third_party = repo_root.join("third_party");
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
            cpp_build.file(repo_root.join(rel));
        }
        cpp_build
            .include(&repo_root)
            .opt_level(3)
            .flag_if_supported("-std=c++17");
        if env::var("N3K0_MARCH_V2").unwrap_or_default() == "1" && target_arch == "x86_64" {
            cpp_build.flag_if_supported("-march=x86-64-v2");
        }
        let mut ci = cflags.iter();
        while let Some(tok) = ci.next() {
            if tok == "-I" {
                if let Some(inc) = ci.next() {
                    cpp_build.flag("-isystem").flag(inc);
                }
            } else if let Some(inc) = tok.strip_prefix("-I") {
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
    } else if target_os == "android" {
        for lib in ["aaudio", "log", "dl", "m"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else if target_os == "linux" {
        for lib in ["dl", "m", "pthread"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
