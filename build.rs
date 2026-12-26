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

fn strip_toml_inline_comment(s: &str) -> &str {
    let mut in_quote = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quote {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quote = !in_quote;
        } else if ch == '#' && !in_quote {
            return &s[..idx];
        }
    }
    s
}

fn parse_tokens_toml(src: &str) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    let mut section = String::new();
    for raw in src.lines() {
        let line = strip_toml_inline_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let mut val = v.trim();
            if let Some(stripped) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                val = stripped;
            }
            let full_key = if section.is_empty() {
                key.to_string()
            } else {
                format!("{section}.{key}")
            };
            map.insert(full_key, val.to_string());
        }
    }
    map
}

fn hex_to_rgb_f32(hex: &str) -> (f32, f32, f32) {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 || !h.is_ascii() {
        return (0.5, 0.5, 0.5);
    }
    let r = u8::from_str_radix(&h[0..2], 16).unwrap_or(128) as f32 / 255.0;
    let g = u8::from_str_radix(&h[2..4], 16).unwrap_or(128) as f32 / 255.0;
    let b = u8::from_str_radix(&h[4..6], 16).unwrap_or(128) as f32 / 255.0;
    (r, g, b)
}

fn generate_design_tokens(manifest_dir: &std::path::Path, out_dir: &std::path::Path) {
    println!("cargo:rerun-if-changed=tokens.toml");
    for f in [
        "assets/fonts/SpaceGrotesk.ttf",
        "assets/fonts/Inter.ttf",
        "assets/fonts/JetBrainsMono.ttf",
        "assets/icons/64.png",
        "assets/icons/128.png",
        "assets/icons/256.png",
    ] {
        println!("cargo:rerun-if-changed={f}");
    }

    let src = std::fs::read_to_string(manifest_dir.join("tokens.toml"))
        .expect("Failed to read tokens.toml");
    let tok = parse_tokens_toml(&src);
    let get = |k: &str| -> &str {
        tok.get(k)
            .map(String::as_str)
            .unwrap_or_else(|| panic!("Missing key `{k}` in tokens.toml"))
    };

    let mut slint_out = String::new();
    slint_out.push_str("// AUTO-GENERATED from tokens.toml by build.rs\n");
    slint_out.push_str("export global Tokens {\n");
    for (prop, key) in [
        ("font-display", "fonts.display"),
        ("font-ui", "fonts.ui"),
        ("font-mono", "fonts.mono"),
    ] {
        slint_out.push_str(&format!("    out property <string> {prop}: \"{}\";\n", get(key)));
    }

    let color_keys = [
        ("fem-a-dark", "palette.fem.a_dark"),
        ("fem-b-dark", "palette.fem.b_dark"),
        ("fem-c-dark", "palette.fem.c_dark"),
        ("fem-a-light", "palette.fem.a_light"),
        ("fem-b-light", "palette.fem.b_light"),
        ("fem-c-light", "palette.fem.c_light"),
        ("masc-a-dark", "palette.masc.a_dark"),
        ("masc-b-dark", "palette.masc.b_dark"),
        ("masc-c-dark", "palette.masc.c_dark"),
        ("masc-a-light", "palette.masc.a_light"),
        ("masc-b-light", "palette.masc.b_light"),
        ("masc-c-light", "palette.masc.c_light"),
        ("prism-a-dark", "palette.prism.a_dark"),
        ("prism-b-dark", "palette.prism.b_dark"),
        ("prism-c-dark", "palette.prism.c_dark"),
        ("prism-a-light", "palette.prism.a_light"),
        ("prism-b-light", "palette.prism.b_light"),
        ("prism-c-light", "palette.prism.c_light"),
        ("aurora-a-dark", "palette.aurora.a_dark"),
        ("aurora-b-dark", "palette.aurora.b_dark"),
        ("aurora-c-dark", "palette.aurora.c_dark"),
        ("aurora-a-light", "palette.aurora.a_light"),
        ("aurora-b-light", "palette.aurora.b_light"),
        ("aurora-c-light", "palette.aurora.c_light"),
        ("ember-a-dark", "palette.ember.a_dark"),
        ("ember-b-dark", "palette.ember.b_dark"),
        ("ember-c-dark", "palette.ember.c_dark"),
        ("ember-a-light", "palette.ember.a_light"),
        ("ember-b-light", "palette.ember.b_light"),
        ("ember-c-light", "palette.ember.c_light"),
        ("mint-a-dark", "palette.mint.a_dark"),
        ("mint-b-dark", "palette.mint.b_dark"),
        ("mint-c-dark", "palette.mint.c_dark"),
        ("mint-a-light", "palette.mint.a_light"),
        ("mint-b-light", "palette.mint.b_light"),
        ("mint-c-light", "palette.mint.c_light"),
        ("mono-a-dark", "palette.mono.a_dark"),
        ("mono-b-dark", "palette.mono.b_dark"),
        ("mono-c-dark", "palette.mono.c_dark"),
        ("mono-a-light", "palette.mono.a_light"),
        ("mono-b-light", "palette.mono.b_light"),
        ("mono-c-light", "palette.mono.c_light"),
        ("gold-dark", "palette.gold.primary_dark"),
        ("gold-hi-dark", "palette.gold.highlight_dark"),
        ("gold-light", "palette.gold.primary_light"),
        ("gold-hi-light", "palette.gold.highlight_light"),
        ("emerald-dark", "palette.semantic.emerald_dark"),
        ("emerald-light", "palette.semantic.emerald_light"),
        ("amber-dark", "palette.semantic.amber_dark"),
        ("amber-light", "palette.semantic.amber_light"),
        ("rose-dark", "palette.semantic.rose_dark"),
        ("rose-light", "palette.semantic.rose_light"),
        ("purple-dark", "palette.semantic.purple_dark"),
        ("purple-light", "palette.semantic.purple_light"),
        ("cyan-dark", "palette.semantic.cyan_dark"),
        ("cyan-light", "palette.semantic.cyan_light"),
        ("obs-bg-base", "surfaces.obsidian.bg_base"),
        ("obs-bg-elevated", "surfaces.obsidian.bg_elevated"),
        ("obs-chrome-bg", "surfaces.obsidian.chrome_bg"),
        ("obs-glass-bg", "surfaces.obsidian.glass_bg"),
        ("obs-card-bg", "surfaces.obsidian.card_bg"),
        ("obs-card-hover", "surfaces.obsidian.card_hover"),
        ("obs-inset-bg", "surfaces.obsidian.inset_bg"),
        ("obs-input-bg", "surfaces.obsidian.input_bg"),
        ("obs-pill-bg", "surfaces.obsidian.pill_bg"),
        ("obs-pill-hover", "surfaces.obsidian.pill_hover"),
        ("obs-dropdown-bg", "surfaces.obsidian.dropdown_bg"),
        ("obs-scrim-bg", "surfaces.obsidian.scrim_bg"),
        ("obs-track-bg", "surfaces.obsidian.track_bg"),
        ("obs-segment-bg", "surfaces.obsidian.segment_bg"),
        ("obs-border-chrome", "surfaces.obsidian.border_chrome"),
        ("obs-border-card", "surfaces.obsidian.border_card"),
        ("obs-border-strong", "surfaces.obsidian.border_strong"),
        ("obs-specular-top", "surfaces.obsidian.specular_top"),
        ("obs-divider", "surfaces.obsidian.divider"),
        ("obs-text-primary", "surfaces.obsidian.text_primary"),
        ("obs-text-secondary", "surfaces.obsidian.text_secondary"),
        ("obs-text-muted", "surfaces.obsidian.text_muted"),
        ("por-bg-base", "surfaces.porcelain.bg_base"),
        ("por-bg-elevated", "surfaces.porcelain.bg_elevated"),
        ("por-chrome-bg", "surfaces.porcelain.chrome_bg"),
        ("por-glass-bg", "surfaces.porcelain.glass_bg"),
        ("por-card-bg", "surfaces.porcelain.card_bg"),
        ("por-card-hover", "surfaces.porcelain.card_hover"),
        ("por-inset-bg", "surfaces.porcelain.inset_bg"),
        ("por-input-bg", "surfaces.porcelain.input_bg"),
        ("por-pill-bg", "surfaces.porcelain.pill_bg"),
        ("por-pill-hover", "surfaces.porcelain.pill_hover"),
        ("por-dropdown-bg", "surfaces.porcelain.dropdown_bg"),
        ("por-scrim-bg", "surfaces.porcelain.scrim_bg"),
        ("por-track-bg", "surfaces.porcelain.track_bg"),
        ("por-segment-bg", "surfaces.porcelain.segment_bg"),
        ("por-border-chrome", "surfaces.porcelain.border_chrome"),
        ("por-border-card", "surfaces.porcelain.border_card"),
        ("por-border-strong", "surfaces.porcelain.border_strong"),
        ("por-specular-top", "surfaces.porcelain.specular_top"),
        ("por-divider", "surfaces.porcelain.divider"),
        ("por-text-primary", "surfaces.porcelain.text_primary"),
        ("por-text-secondary", "surfaces.porcelain.text_secondary"),
        ("por-text-muted", "surfaces.porcelain.text_muted"),
        ("oled-bg-base", "surfaces.oled.bg_base"),
        ("oled-bg-elevated", "surfaces.oled.bg_elevated"),
        ("oled-chrome-bg", "surfaces.oled.chrome_bg"),
        ("oled-glass-bg", "surfaces.oled.glass_bg"),
        ("oled-card-bg", "surfaces.oled.card_bg"),
        ("oled-card-hover", "surfaces.oled.card_hover"),
        ("oled-inset-bg", "surfaces.oled.inset_bg"),
        ("oled-input-bg", "surfaces.oled.input_bg"),
        ("oled-pill-bg", "surfaces.oled.pill_bg"),
        ("oled-pill-hover", "surfaces.oled.pill_hover"),
        ("oled-dropdown-bg", "surfaces.oled.dropdown_bg"),
        ("oled-scrim-bg", "surfaces.oled.scrim_bg"),
        ("oled-track-bg", "surfaces.oled.track_bg"),
        ("oled-segment-bg", "surfaces.oled.segment_bg"),
        ("oled-border-chrome", "surfaces.oled.border_chrome"),
        ("oled-border-card", "surfaces.oled.border_card"),
        ("oled-border-strong", "surfaces.oled.border_strong"),
        ("oled-specular-top", "surfaces.oled.specular_top"),
        ("oled-divider", "surfaces.oled.divider"),
        ("oled-text-primary", "surfaces.oled.text_primary"),
        ("oled-text-secondary", "surfaces.oled.text_secondary"),
        ("oled-text-muted", "surfaces.oled.text_muted"),
    ];
    for (prop, key) in color_keys {
        slint_out.push_str(&format!("    out property <color> {prop}: {};\n", get(key)));
    }
    for (prop, key) in [
        ("radius-sm", "metrics.radius_sm"),
        ("radius-md", "metrics.radius_md"),
        ("radius-lg", "metrics.radius_lg"),
        ("blur-overlay", "metrics.blur_overlay"),
        ("blur-chrome", "metrics.blur_chrome"),
        ("titlebar-height", "metrics.titlebar_height"),
        ("rail-width", "metrics.rail_width"),
        ("hero-height", "metrics.hero_height"),
        ("hero-compact-height", "metrics.hero_compact_height"),
    ] {
        slint_out.push_str(&format!("    out property <length> {prop}: {}px;\n", get(key)));
    }
    slint_out.push_str("}\n");
    std::fs::write(out_dir.join("tokens_generated.slint"), slint_out)
        .expect("Failed to write tokens_generated.slint");

    let mut rs_out = String::new();
    rs_out.push_str("// AUTO-GENERATED from tokens.toml by build.rs\n");
    let rgb_consts = [
        ("FEM_A_DARK", "palette.fem.a_dark"),
        ("FEM_B_DARK", "palette.fem.b_dark"),
        ("FEM_C_DARK", "palette.fem.c_dark"),
        ("FEM_A_LIGHT", "palette.fem.a_light"),
        ("FEM_B_LIGHT", "palette.fem.b_light"),
        ("FEM_C_LIGHT", "palette.fem.c_light"),
        ("MASC_A_DARK", "palette.masc.a_dark"),
        ("MASC_B_DARK", "palette.masc.b_dark"),
        ("MASC_C_DARK", "palette.masc.c_dark"),
        ("MASC_A_LIGHT", "palette.masc.a_light"),
        ("MASC_B_LIGHT", "palette.masc.b_light"),
        ("MASC_C_LIGHT", "palette.masc.c_light"),
        ("PRISM_A_DARK", "palette.prism.a_dark"),
        ("PRISM_B_DARK", "palette.prism.b_dark"),
        ("PRISM_C_DARK", "palette.prism.c_dark"),
        ("PRISM_A_LIGHT", "palette.prism.a_light"),
        ("PRISM_B_LIGHT", "palette.prism.b_light"),
        ("PRISM_C_LIGHT", "palette.prism.c_light"),
        ("AURORA_A_DARK", "palette.aurora.a_dark"),
        ("AURORA_B_DARK", "palette.aurora.b_dark"),
        ("AURORA_C_DARK", "palette.aurora.c_dark"),
        ("AURORA_A_LIGHT", "palette.aurora.a_light"),
        ("AURORA_B_LIGHT", "palette.aurora.b_light"),
        ("AURORA_C_LIGHT", "palette.aurora.c_light"),
        ("EMBER_A_DARK", "palette.ember.a_dark"),
        ("EMBER_B_DARK", "palette.ember.b_dark"),
        ("EMBER_C_DARK", "palette.ember.c_dark"),
        ("EMBER_A_LIGHT", "palette.ember.a_light"),
        ("EMBER_B_LIGHT", "palette.ember.b_light"),
        ("EMBER_C_LIGHT", "palette.ember.c_light"),
        ("MINT_A_DARK", "palette.mint.a_dark"),
        ("MINT_B_DARK", "palette.mint.b_dark"),
        ("MINT_C_DARK", "palette.mint.c_dark"),
        ("MINT_A_LIGHT", "palette.mint.a_light"),
        ("MINT_B_LIGHT", "palette.mint.b_light"),
        ("MINT_C_LIGHT", "palette.mint.c_light"),
        ("MONO_A_DARK", "palette.mono.a_dark"),
        ("MONO_B_DARK", "palette.mono.b_dark"),
        ("MONO_C_DARK", "palette.mono.c_dark"),
        ("MONO_A_LIGHT", "palette.mono.a_light"),
        ("MONO_B_LIGHT", "palette.mono.b_light"),
        ("MONO_C_LIGHT", "palette.mono.c_light"),
        ("GOLD_DARK", "palette.gold.primary_dark"),
        ("GOLD_HI_DARK", "palette.gold.highlight_dark"),
        ("GOLD_LIGHT", "palette.gold.primary_light"),
        ("GOLD_HI_LIGHT", "palette.gold.highlight_light"),
        ("EMERALD_DARK", "palette.semantic.emerald_dark"),
        ("EMERALD_LIGHT", "palette.semantic.emerald_light"),
        ("AMBER_DARK", "palette.semantic.amber_dark"),
        ("AMBER_LIGHT", "palette.semantic.amber_light"),
        ("ROSE_DARK", "palette.semantic.rose_dark"),
        ("ROSE_LIGHT", "palette.semantic.rose_light"),
        ("PURPLE_DARK", "palette.semantic.purple_dark"),
        ("PURPLE_LIGHT", "palette.semantic.purple_light"),
        ("CYAN_DARK", "palette.semantic.cyan_dark"),
        ("CYAN_LIGHT", "palette.semantic.cyan_light"),
        ("OBS_BG_BASE", "surfaces.obsidian.bg_base"),
        ("POR_BG_BASE", "surfaces.porcelain.bg_base"),
    ];
    for (name, key) in rgb_consts {
        let (r, g, b) = hex_to_rgb_f32(get(key));
        rs_out.push_str(&format!(
            "#[allow(dead_code)] pub const {name}: [f32; 3] = [{r:.5}, {g:.5}, {b:.5}];\n"
        ));
    }
    for preset in ["snappy", "bouncy", "smooth", "heavy"] {
        let up = preset.to_ascii_uppercase();
        let k = get(&format!("springs.{preset}.stiffness"));
        let d = get(&format!("springs.{preset}.damping"));
        let m = get(&format!("springs.{preset}.mass"));
        rs_out.push_str(&format!(
            "#[allow(dead_code)] pub const SPRING_{up}: (f32, f32, f32) = ({k}, {d}, {m});\n"
        ));
    }
    std::fs::write(out_dir.join("design_tokens.rs"), rs_out)
        .expect("Failed to write design_tokens.rs");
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
        "ui/titlebar.slint",
        "ui/sidebar.slint",
        "ui/focus_mode.slint",
        "ui/overlays.slint",
    ] {
        println!("cargo:rerun-if-changed={rel}");
    }
    println!("cargo:rerun-if-env-changed=REQUIRE_AEC");
    println!("cargo:rerun-if-env-changed=N3K0_MARCH_V2");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_ALLOW_CROSS");
    println!("cargo:rerun-if-env-changed=WINDRES");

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
    } else if target_os == "linux" {
        for lib in ["dl", "m", "pthread"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }

    // 2. Generate Optical Kinetic design tokens (`tokens.toml` -> Slint + Rust) & compile Slint UI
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
