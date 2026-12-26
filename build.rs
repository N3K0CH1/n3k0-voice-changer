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

fn parse_color_rgba(raw: &str) -> [u8; 4] {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        assert!(hex.is_ascii(), "Non-ASCII hex color in tokens.toml: {raw:?}");
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).expect("invalid hex R");
            let g = u8::from_str_radix(&hex[2..4], 16).expect("invalid hex G");
            let b = u8::from_str_radix(&hex[4..6], 16).expect("invalid hex B");
            return [r, g, b, 255];
        } else if hex.len() == 8 {
            let r = u8::from_str_radix(&hex[0..2], 16).expect("invalid hex R");
            let g = u8::from_str_radix(&hex[2..4], 16).expect("invalid hex G");
            let b = u8::from_str_radix(&hex[4..6], 16).expect("invalid hex B");
            let a = u8::from_str_radix(&hex[6..8], 16).expect("invalid hex A");
            return [r, g, b, a];
        }
        panic!("Unsupported hex color length in tokens.toml: {raw:?}");
    }
    if let Some(inner) = s.strip_prefix("rgba(").and_then(|x| x.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        assert_eq!(parts.len(), 4, "Invalid rgba() color in tokens.toml: {raw:?}");
        let r: u8 = parts[0].parse().expect("invalid rgba R");
        let g: u8 = parts[1].parse().expect("invalid rgba G");
        let b: u8 = parts[2].parse().expect("invalid rgba B");
        let af: f32 = parts[3].parse().expect("invalid rgba A");
        let a = (af.clamp(0.0, 1.0) * 255.0).round() as u8;
        return [r, g, b, a];
    }
    panic!("Unsupported color syntax in tokens.toml: {raw:?}");
}

fn rgba_to_rgb_f32(c: [u8; 4]) -> (f32, f32, f32) {
    (c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0)
}

fn watch_dir_recursive(dir: &Path, ext: &str) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            watch_dir_recursive(&p, ext);
        } else if p.extension().and_then(|e| e.to_str()) == Some(ext) {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
}

fn generate_design_tokens(manifest_dir: &Path, out_dir: &Path) {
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

    let color_keys: &[(&str, &str)] = &[
        // 7 Energy Spectra + Scarce Champagne Gold + Semantic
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
        // Obsidian Studio (Dark)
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
        // Porcelain Paper (Light)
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
        // Pure OLED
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
        // High Contrast AAA Dark
        ("hc-dark-bg-base", "surfaces.hc_dark.bg_base"),
        ("hc-dark-bg-elevated", "surfaces.hc_dark.bg_elevated"),
        ("hc-dark-card-bg", "surfaces.hc_dark.card_bg"),
        ("hc-dark-card-hover", "surfaces.hc_dark.card_hover"),
        ("hc-dark-card-selected", "surfaces.hc_dark.card_selected"),
        ("hc-dark-inset-bg", "surfaces.hc_dark.inset_bg"),
        ("hc-dark-input-bg", "surfaces.hc_dark.input_bg"),
        ("hc-dark-pill-bg", "surfaces.hc_dark.pill_bg"),
        ("hc-dark-pill-hover", "surfaces.hc_dark.pill_hover"),
        ("hc-dark-dropdown-bg", "surfaces.hc_dark.dropdown_bg"),
        ("hc-dark-track-bg", "surfaces.hc_dark.track_bg"),
        ("hc-dark-segment-bg", "surfaces.hc_dark.segment_bg"),
        ("hc-dark-border-chrome", "surfaces.hc_dark.border_chrome"),
        ("hc-dark-border-card", "surfaces.hc_dark.border_card"),
        ("hc-dark-border-strong", "surfaces.hc_dark.border_strong"),
        ("hc-dark-divider", "surfaces.hc_dark.divider"),
        ("hc-dark-text-primary", "surfaces.hc_dark.text_primary"),
        ("hc-dark-text-secondary", "surfaces.hc_dark.text_secondary"),
        ("hc-dark-text-muted", "surfaces.hc_dark.text_muted"),
        ("hc-dark-accent-a", "surfaces.hc_dark.accent_a"),
        ("hc-dark-accent-b", "surfaces.hc_dark.accent_b"),
        ("hc-dark-cta-a", "surfaces.hc_dark.cta_a"),
        ("hc-dark-cta-b", "surfaces.hc_dark.cta_b"),
        ("hc-dark-emerald", "surfaces.hc_dark.emerald"),
        ("hc-dark-amber", "surfaces.hc_dark.amber"),
        ("hc-dark-rose", "surfaces.hc_dark.rose"),
        ("hc-dark-purple", "surfaces.hc_dark.purple"),
        ("hc-dark-cyan", "surfaces.hc_dark.cyan"),
        ("hc-dark-gold", "surfaces.hc_dark.gold"),
        ("hc-dark-gold-hi", "surfaces.hc_dark.gold_hi"),
        // High Contrast AAA Light
        ("hc-light-bg-base", "surfaces.hc_light.bg_base"),
        ("hc-light-bg-elevated", "surfaces.hc_light.bg_elevated"),
        ("hc-light-card-bg", "surfaces.hc_light.card_bg"),
        ("hc-light-card-hover", "surfaces.hc_light.card_hover"),
        ("hc-light-card-selected", "surfaces.hc_light.card_selected"),
        ("hc-light-inset-bg", "surfaces.hc_light.inset_bg"),
        ("hc-light-input-bg", "surfaces.hc_light.input_bg"),
        ("hc-light-pill-bg", "surfaces.hc_light.pill_bg"),
        ("hc-light-pill-hover", "surfaces.hc_light.pill_hover"),
        ("hc-light-dropdown-bg", "surfaces.hc_light.dropdown_bg"),
        ("hc-light-track-bg", "surfaces.hc_light.track_bg"),
        ("hc-light-segment-bg", "surfaces.hc_light.segment_bg"),
        ("hc-light-border-chrome", "surfaces.hc_light.border_chrome"),
        ("hc-light-border-card", "surfaces.hc_light.border_card"),
        ("hc-light-border-strong", "surfaces.hc_light.border_strong"),
        ("hc-light-divider", "surfaces.hc_light.divider"),
        ("hc-light-text-primary", "surfaces.hc_light.text_primary"),
        ("hc-light-text-secondary", "surfaces.hc_light.text_secondary"),
        ("hc-light-text-muted", "surfaces.hc_light.text_muted"),
        ("hc-light-accent-a", "surfaces.hc_light.accent_a"),
        ("hc-light-accent-b", "surfaces.hc_light.accent_b"),
        ("hc-light-cta-a", "surfaces.hc_light.cta_a"),
        ("hc-light-cta-b", "surfaces.hc_light.cta_b"),
        ("hc-light-emerald", "surfaces.hc_light.emerald"),
        ("hc-light-amber", "surfaces.hc_light.amber"),
        ("hc-light-rose", "surfaces.hc_light.rose"),
        ("hc-light-purple", "surfaces.hc_light.purple"),
        ("hc-light-cyan", "surfaces.hc_light.cyan"),
        ("hc-light-gold", "surfaces.hc_light.gold"),
        ("hc-light-gold-hi", "surfaces.hc_light.gold_hi"),
    ];
    for &(prop, key) in color_keys {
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
    for &(prop, key) in color_keys {
        let rgba = parse_color_rgba(get(key));
        let (r, g, b) = rgba_to_rgb_f32(rgba);
        let const_name = prop.to_ascii_uppercase().replace('-', "_");
        rs_out.push_str(&format!(
            "#[allow(dead_code)] pub const {const_name}: [f32; 3] = [{r:.5}, {g:.5}, {b:.5}];\n"
        ));
        rs_out.push_str(&format!(
            "#[allow(dead_code)] pub const {const_name}_RGBA: [u8; 4] = [{}, {}, {}, {}];\n",
            rgba[0], rgba[1], rgba[2], rgba[3]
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

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    // Watch ONLY Slint UI files & Windows icon resources (C11/C++ build is isolated in crates/n3k0-engine-sys)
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
