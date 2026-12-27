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

fn replace_case_insensitive_unicode(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    if needle.is_ascii() {
        return replace_case_insensitive_ascii(haystack, needle, replacement);
    }
    let needle_low: Vec<char> = needle.to_lowercase().chars().collect();
    if needle_low.is_empty() {
        return haystack.to_string();
    }
    let chars: Vec<(usize, char)> = haystack.char_indices().collect();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0usize;
    while i < chars.len() {
        let mut matched = true;
        let mut j = i;
        let mut k = 0usize;
        while k < needle_low.len() {
            if j >= chars.len() {
                matched = false;
                break;
            }
            let mut lc_it = chars[j].1.to_lowercase();
            let mut ok_ch = true;
            for lc in &mut lc_it {
                if k >= needle_low.len() || lc != needle_low[k] {
                    ok_ch = false;
                    break;
                }
                k += 1;
            }
            if !ok_ch {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched && k == needle_low.len() {
            out.push_str(replacement);
            i = j;
        } else {
            out.push(chars[i].1);
            i += 1;
        }
    }
    out
}

fn find_substr(haystack: &str, needle: &str, case_insensitive: bool) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    if !case_insensitive {
        return haystack.find(needle).map(|i| (i, i + needle.len()));
    }
    if needle.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle.as_bytes();
        if nb.len() > hb.len() {
            return None;
        }
        let mut i = 0;
        while i + nb.len() <= hb.len() {
            if hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                return Some((i, i + nb.len()));
            }
            i += haystack[i..].chars().next().map_or(1, char::len_utf8);
        }
        return None;
    }
    let needle_low: Vec<char> = needle.to_lowercase().chars().collect();
    let chars: Vec<(usize, char)> = haystack.char_indices().collect();
    for i in 0..chars.len() {
        let mut j = i;
        let mut k = 0usize;
        let mut ok = true;
        while k < needle_low.len() {
            if j >= chars.len() {
                ok = false;
                break;
            }
            for lc in chars[j].1.to_lowercase() {
                if k >= needle_low.len() || lc != needle_low[k] {
                    ok = false;
                    break;
                }
                k += 1;
            }
            if !ok {
                break;
            }
            j += 1;
        }
        if ok && k == needle_low.len() {
            let start = chars[i].0;
            let end = if j < chars.len() {
                chars[j].0
            } else {
                haystack.len()
            };
            return Some((start, end));
        }
    }
    None
}

/// Strip explicit home paths, OS usernames, and MAC addresses from diagnostic lines.
pub fn redact_sensitive_with_env(
    text: &str,
    homes: &[&str],
    users: &[&str],
    case_insensitive: bool,
) -> String {
    let mut out = text.to_string();
    for home in homes {
        let trimmed = home.trim();
        if trimmed.len() > 1 {
            out = if case_insensitive {
                replace_case_insensitive_unicode(&out, trimmed, "<HOME>")
            } else {
                out.replace(trimmed, "<HOME>")
            };
            let slash = trimmed.replace('\\', "/");
            if slash != trimmed {
                out = if case_insensitive {
                    replace_case_insensitive_unicode(&out, &slash, "<HOME>")
                } else {
                    out.replace(&slash, "<HOME>")
                };
            }
        }
    }
    for u in users {
        let trimmed = u.trim();
        if trimmed.len() >= 2 {
            for sep in ['/', '\\'] {
                let pat = format!("{sep}{trimmed}");
                let mut rebuilt = String::with_capacity(out.len());
                let mut rest = out.as_str();
                while let Some((idx, after)) = find_substr(rest, &pat, case_insensitive) {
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
            if trimmed.len() >= 3 {
                let mut rebuilt = String::with_capacity(out.len());
                let mut rest = out.as_str();
                while let Some((idx, after)) = find_substr(rest, trimmed, case_insensitive) {
                    let prev_ok = rest[..idx]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !c.is_alphanumeric() && c != '_');
                    let next_ok = rest[after..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_alphanumeric() && c != '_');
                    rebuilt.push_str(&rest[..idx]);
                    if prev_ok && next_ok {
                        rebuilt.push_str("<USER>");
                    } else {
                        rebuilt.push_str(&rest[idx..after]);
                    }
                    rest = &rest[after..];
                }
                rebuilt.push_str(rest);
                out = rebuilt;
            }
        }
    }
    out = redact_unc_hosts(&out);
    redact_mac_addresses(&out)
}

/// Redact Windows UNC hostnames (`\\server\share` -> `\\<HOST>\share`).
fn redact_unc_hosts(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("\\\\") {
        let prev_is_slash = rest[..idx].ends_with('\\');
        out.push_str(&rest[..idx]);
        let after_prefix = &rest[idx + 2..];
        if !prev_is_slash {
            if let Some(sep_off) = after_prefix.find('\\') {
                let host = &after_prefix[..sep_off];
                if !host.is_empty()
                    && !host.chars().any(|c| c.is_whitespace() || c == '/' || c == ':')
                    && host != "<HOST>"
                {
                    out.push_str("\\\\<HOST>\\");
                    rest = &after_prefix[sep_off + 1..];
                    continue;
                }
            }
        }
        out.push_str("\\\\");
        rest = after_prefix;
    }
    out.push_str(rest);
    out
}

/// Strip local home paths and OS usernames from diagnostic lines before sharing.
pub fn redact_sensitive(text: &str) -> String {
    let homes_owned: Vec<String> = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .collect();
    let users_owned: Vec<String> = ["USER", "USERNAME", "LOGNAME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .collect();
    let homes: Vec<&str> = homes_owned.iter().map(String::as_str).collect();
    let users: Vec<&str> = users_owned.iter().map(String::as_str).collect();
    redact_sensitive_with_env(text, &homes, &users, cfg!(windows))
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
    let has_pcnsf = super::valid_pcnsf_model(&paths.rvc_models_dir.join(crate::config::PCNSF_FILENAME))
        || super::valid_pcnsf_model(&models_dir.join(crate::config::PCNSF_FILENAME));
    let has_meanvc2 = super::valid_meanvc2_dir(&paths.rvc_models_dir.join("meanvc2"))
        || super::valid_meanvc2_dir(&models_dir.join("meanvc2"));
    let has_seedvc2 = super::valid_seedvc2_dir(&paths.rvc_models_dir.join("seedvc2"))
        || super::valid_seedvc2_dir(&models_dir.join("seedvc2"));

    let bk_label = if last_meter.rvc_state == 1 {
        if last_meter.rvc_sr == 22050 {
            "Seed-VC v2"
        } else if last_meter.rvc_sr == 16000 {
            "MeanVC2"
        } else {
            "RVC v2"
        }
    } else if last_meter.np_state == 2 {
        "PC-NSF 44k"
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
            "Neural engines: flashsr={} | pcnsf={} | rvc={} | meanvc2={} | seedvc2={}",
            cfg.neural_polish,
            cfg.pcnsf_enable,
            cfg.rvc_enable,
            cfg.meanvc_enable,
            cfg.seedvc_enable
        ),
        format!(
            "Low latency: {} | Echo cancel: {}",
            cfg.low_latency, cfg.echo_cancel
        ),
        format!(
            "ONNX models: flashsr={has_flashsr}, gtcrn={has_gtcrn}, swiftf0={has_swiftf0}, pcnsf={has_pcnsf}, meanvc2={has_meanvc2}, seedvc2={has_seedvc2}"
        ),
        format!(
            "Connected apps: {}",
            if connected_apps.is_empty() {
                "none detected".to_string()
            } else {
                redact_sensitive(&connected_apps.join(", "))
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
