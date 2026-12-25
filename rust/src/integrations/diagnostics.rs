//! Privacy-safe diagnostics & bug-report text builder.

use crate::config::{AppConfig, AppPaths, APP_NAME, DENOISE_GTCRN, MODE_MASC, VERSION};
use crate::engine_ffi::FullTelemetry;

fn replace_case_insensitive_ascii(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || !needle.is_ascii() {
        return haystack.replace(needle, replacement);
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return haystack.to_string();
    }
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0;
    while i < hb.len() {
        if i + nb.len() <= hb.len() && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            out.push_str(replacement);
            i += nb.len();
        } else if let Some(ch) = haystack[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn find_substr(haystack: &str, needle: &str, case_insensitive: bool) -> Option<usize> {
    if !case_insensitive || !needle.is_ascii() {
        return haystack.find(needle);
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    let mut i = 0;
    while i + nb.len() <= hb.len() {
        if hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return Some(i);
        }
        i += haystack[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Strip local home paths and OS usernames from diagnostic lines before sharing.
pub fn redact_sensitive(text: &str) -> String {
    let mut out = text.to_string();
    for env_h in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(env_h) {
            let trimmed = home.trim();
            if trimmed.len() > 1 {
                out = if cfg!(windows) {
                    replace_case_insensitive_ascii(&out, trimmed, "<HOME>")
                } else {
                    out.replace(trimmed, "<HOME>")
                };
                let slash = trimmed.replace('\\', "/");
                if slash != trimmed {
                    out = if cfg!(windows) {
                        replace_case_insensitive_ascii(&out, &slash, "<HOME>")
                    } else {
                        out.replace(&slash, "<HOME>")
                    };
                }
            }
        }
    }
    for env_k in ["USER", "USERNAME", "LOGNAME"] {
        if let Ok(u) = std::env::var(env_k) {
            let trimmed = u.trim();
            if trimmed.len() >= 2 {
                for sep in ['/', '\\'] {
                    let pat = format!("{sep}{trimmed}");
                    let mut rebuilt = String::with_capacity(out.len());
                    let mut rest = out.as_str();
                    while let Some(idx) = find_substr(rest, &pat, cfg!(windows)) {
                        let after = idx + pat.len();
                        let end_ok = rest[after..].chars().next().is_none_or(|c| {
                            matches!(
                                c,
                                '/' | '\\'
                                    | ' '
                                    | ':'
                                    | ';'
                                    | ','
                                    | '\''
                                    | '"'
                                    | ')'
                                    | ']'
                                    | '\n'
                                    | '\r'
                            )
                        });
                        rebuilt.push_str(&rest[..idx]);
                        if end_ok {
                            rebuilt.push(sep);
                            rebuilt.push_str("<USER>");
                            rest = &rest[after..];
                        } else {
                            rebuilt.push_str(&rest[idx..after]);
                            rest = &rest[after..];
                        }
                    }
                    rebuilt.push_str(rest);
                    out = rebuilt;
                }
            }
        }
    }
    redact_mac_addresses(&out)
}

/// Redact Bluetooth / network MAC addresses (e.g. `bluez_input.AA_BB_CC_DD_EE_FF` or `AA:BB:CC:DD:EE:FF`).
fn redact_mac_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    if bytes.len() < 17 {
        return text.to_string();
    }
    let is_hex = |b: u8| b.is_ascii_hexdigit();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 17 <= bytes.len() {
            let sep = bytes[i + 2];
            if (sep == b':' || sep == b'_' || sep == b'-')
                && bytes[i + 5] == sep
                && bytes[i + 8] == sep
                && bytes[i + 11] == sep
                && bytes[i + 14] == sep
                && [0, 1, 3, 4, 6, 7, 9, 10, 12, 13, 15, 16]
                    .iter()
                    .all(|&o| is_hex(bytes[i + o]))
            {
                let prev_ok = i == 0 || !bytes[i - 1].is_ascii_hexdigit();
                let next_ok = i + 17 == bytes.len() || !bytes[i + 17].is_ascii_hexdigit();
                if prev_ok && next_ok {
                    out.push_str("<MAC>");
                    i += 17;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn build_diagnostics_report(
    paths: &AppPaths,
    cfg: &AppConfig,
    state: &str,
    last_meter: &FullTelemetry,
    connected_apps: &[String],
    warnings: &[String],
) -> String {
    let models_dir = paths.assets_dir.join("models");
    let has_flashsr = models_dir.join("flashsr.onnx").exists();
    let has_gtcrn = models_dir.join("gtcrn_simple.onnx").exists();
    let has_swiftf0 = models_dir.join("swiftf0.onnx").exists();

    let bk_label = if last_meter.rvc_state == 1 {
        "RVC v2"
    } else if last_meter.backend == 0 {
        "TRUE-ENV CEP"
    } else {
        "HNM-PSOLA"
    };

    let mut lines = vec![
        format!("{APP_NAME} v{VERSION} (Native Rust + Slint Studio, In-Process C11 Engine)"),
        format!("OS: {} ({})", std::env::consts::OS, std::env::consts::ARCH),
        format!("Engine state: {state}"),
        format!(
            "Voice mode: {} | Preset: {}",
            if cfg.voice_mode == MODE_MASC {
                "Masculine"
            } else {
                "Feminine"
            },
            cfg.preset
        ),
        format!(
            "Denoiser: strength={:.0}%, mode={}",
            cfg.denoise * 100.0,
            if cfg.denoise_mode == DENOISE_GTCRN {
                "GTCRN Neural"
            } else {
                "Bark DSP"
            }
        ),
        format!(
            "FlashSR Neural Polish: {} | RVC Persona enabled: {}",
            cfg.neural_polish, cfg.rvc_enable
        ),
        format!(
            "Low latency: {} | Echo cancel: {}",
            cfg.low_latency, cfg.echo_cancel
        ),
        format!(
            "Bundled ONNX models: flashsr={has_flashsr}, gtcrn={has_gtcrn}, swiftf0={has_swiftf0}"
        ),
        format!(
            "Connected apps: {}",
            if connected_apps.is_empty() {
                "none detected".to_string()
            } else {
                connected_apps.join(", ")
            }
        ),
        format!(
            "Last telemetry: lat={:.0} ms | bk={bk_label} | noise={:.1} dB | gr={:.1} dB | rvc={} ({:.1} ms)",
            last_meter.lat_ms,
            last_meter.noise_db,
            last_meter.comp_gr_db,
            last_meter.rvc_state,
            last_meter.rvc_ms,
        ),
        String::new(),
        "Recent warnings / events:".to_string(),
    ];
    if warnings.is_empty() {
        lines.push("  (none)".to_string());
    } else {
        let start = warnings.len().saturating_sub(15);
        for w in &warnings[start..] {
            lines.push(redact_sensitive(w));
        }
    }
    lines.join("\n")
}
