//! N3K0 Voice Changer v4.0 — Native Rust + Slint Studio library & in-process C11 DSP engine bridge.

pub mod app;
pub mod audio_sys;
pub mod charts;
pub mod config;
pub mod domain;
pub mod engine_ffi;
pub mod engine_transport;
pub mod gpu_renderer;
pub mod integrations;
pub mod motion;
pub mod software_canvas;
pub mod theme;
pub mod vbcable;

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use crate::audio_sys::{
        decode_audio_symphonia, extract_wav_peaks, find_paired_dry, is_own_virtual_mic,
        write_wav_16bit_48k_mono,
    };
    use crate::config::{
        decode_share_code, encode_share_code, export_full_profile, import_full_profile,
        parse_semver, preset_by_name, sanitize, AppConfig, MODE_FEM, MODE_MASC, PITCH_AUTO,
        PITCH_FIXED, VERSION,
    };
    use crate::engine_ffi::{process_offline_f32, OfflineProcessRequest};
    use crate::integrations::{
        build_tray_rgba, parse_osc_packets, redact_sensitive, send_ipc_command_to, LocalApiServer,
        LocalIpcServer, OscArg, TrayState,
    };
    use crate::theme::{contrast_ratio, parse_hex, resolve_optical_palette, THEME_CHOICES};

    #[test]
    fn test_config_sanitize_and_migrations() {
        let raw = json!({
            "config_version": 5,
            "voice_mode": 0,
            "preset": "Medium",
            "pitch_mode": 2,
            "formant": 99.0,
            "target_hz": -100.0,
            "pitch_st": "bad",
            "f0_est": 122.0,
            "timbre_est": 1245.0,
            "profile_conf": 0.0,
            "ws_port": 80,
            "osc_port": 999999,
            "custom_accent_fem": "not-a-color",
            "mode_profiles": {
                "0": { "preset": "Strong", "formant": 1.24 }
            },
            "custom_presets": {
                "0": {
                    "MyVoice": { "formant": 1.15, "target_hz": 190.0 }
                }
            }
        });
        let cfg = sanitize(Some(&raw));
        // Clamped within valid parameter bounds
        assert!((cfg.formant - 1.40).abs() < 1e-6);
        assert!((cfg.target_hz - 85.0).abs() < 1e-6);
        // Preserves explicit 0.0 confidence rather than overwriting
        assert_eq!(cfg.profile_conf, 0.0);
        assert_eq!(cfg.f0_est, 122.0);
        // Port clamping
        assert!(cfg.ws_port >= 1024);
        assert!(cfg.osc_port >= 1024);
        // Invalid custom hex reverts to safe default
        assert!(parse_hex(&cfg.custom_accent_fem).is_some());
        // v5 -> v6 migration marks existing users first_run_done
        assert_eq!(cfg.config_version, 6);
        assert!(cfg.first_run_done);
        // Custom presets & mode_profiles preserved
        assert!(cfg.custom_presets["0"].contains_key("MyVoice"));
        assert_eq!(cfg.mode_profiles["0"]["preset"].as_str(), Some("Strong"));
    }

    #[test]
    fn test_share_code_roundtrip_and_zip_bomb_guard() {
        let payload = json!({
            "name": "Silky Alto",
            "voice_mode": MODE_FEM,
            "params": { "formant": 1.16, "target_hz": 182.0, "warmth": -2.5 }
        });
        let code = encode_share_code(&payload).expect("encode share code");
        assert!(code.starts_with("n3k0://preset/"));
        let decoded = decode_share_code(&code).expect("decode share code");
        assert_eq!(decoded["name"], "Silky Alto");
        assert_eq!(decoded["params"]["formant"], 1.16);

        // Build a synthetic >64 KiB highly-compressible zlib payload (zip-bomb guard)
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        let big = format!(r#"{{"pad":"{}"}}"#, "A".repeat(120_000));
        enc.write_all(big.as_bytes()).unwrap();
        let compressed = enc.finish().unwrap();
        let bomb_code = format!("n3k0://preset/{}", URL_SAFE_NO_PAD.encode(compressed));
        assert!(
            decode_share_code(&bomb_code).is_none(),
            "zip-bomb >64 KiB must be rejected"
        );
    }

    #[test]
    fn test_full_profile_backup_roundtrip() {
        assert_eq!(crate::config::ALL_SLIDER_PARAMS.len(), 29);
        let cfg = AppConfig {
            preset: "Strong".into(),
            formant: 1.21,
            input_device: "alsa_input.secret".into(),
            ws_enable: true,
            global_hotkeys: true,
            ..Default::default()
        };
        let tmp = std::env::temp_dir().join(format!("n3k0-test-prof-{}.n3k0profile", std::process::id()));
        export_full_profile(&tmp, &cfg).expect("export");
        let raw_txt = std::fs::read_to_string(&tmp).expect("read exported profile");
        let exported_json: serde_json::Value = serde_json::from_str(&raw_txt).expect("valid json");
        let exported_settings = exported_json["settings"].as_object().expect("settings obj");
        for &k in crate::config::HOST_LOCAL_STRIP_KEYS {
            assert!(
                !exported_settings.contains_key(k),
                "export_full_profile leaked host-local key: {k}"
            );
        }
        let loaded = import_full_profile(&tmp).expect("import");
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded["preset"], "Strong");
        assert_eq!(loaded["formant"], 1.21);
        for &k in crate::config::HOST_LOCAL_STRIP_KEYS {
            assert!(
                loaded.get(k).is_none(),
                "import_full_profile leaked host-local key: {k}"
            );
        }
    }

    #[test]
    fn test_theme_wcag_contrast_all_themes() {
        // Legacy theme IDs map cleanly through sync_optical_from_legacy_theme -> resolve_optical_palette
        for &(tid, _) in THEME_CHOICES {
            for mode in [MODE_FEM, MODE_MASC] {
                let mut cfg = AppConfig::default();
                crate::app::optical::sync_optical_from_legacy_theme(&mut cfg, tid);
                let pal = resolve_optical_palette(
                    &cfg.surface_theme,
                    &cfg.energy_spectrum,
                    cfg.high_contrast,
                    mode,
                    "#facc15",
                    "#0ea5e9",
                );
                let text_bg = contrast_ratio(pal.text, pal.card_bg, pal.bg_top);
                assert!(
                    text_bg >= 4.5,
                    "Theme {tid} mode {mode}: text/card contrast {text_bg:.2} < 4.5"
                );
                let muted_bg = contrast_ratio(pal.muted, pal.card_bg, pal.bg_top);
                assert!(
                    muted_bg >= 3.0,
                    "Theme {tid} mode {mode}: muted/card contrast {muted_bg:.2} < 3.0"
                );
                let btn_fg = contrast_ratio(pal.on_accent, pal.accent, pal.card_bg);
                assert!(
                    btn_fg >= 4.5,
                    "Theme {tid} mode {mode}: on_accent/accent contrast {btn_fg:.2} < 4.5"
                );
            }
        }
        // Full Optical Kinetic matrix: 3 Surfaces × 9 Energy Spectra × Orthogonal Dark/Light AAA
        for surface in ["obsidian", "porcelain", "oled"] {
            for spectrum in ["auto", "fem", "masc", "prism", "aurora", "ember", "mint", "mono", "custom"] {
                for hc in [false, true] {
                    for mode in [MODE_FEM, MODE_MASC] {
                        let pal = resolve_optical_palette(surface, spectrum, hc, mode, "#8b5cf6", "#2563eb");
                        let text_bg = contrast_ratio(pal.text, pal.card_bg, pal.bg_top);
                        let min_text = if hc { 7.0 } else { 4.5 };
                        assert!(
                            text_bg >= min_text,
                            "Optical {surface}/{spectrum}/hc={hc}/mode={mode}: text/card {text_bg:.2} < {min_text}"
                        );
                        let muted_bg = contrast_ratio(pal.muted, pal.card_bg, pal.bg_top);
                        let min_muted = if hc { 4.5 } else { 3.0 };
                        assert!(
                            muted_bg >= min_muted,
                            "Optical {surface}/{spectrum}/hc={hc}/mode={mode}: muted/card {muted_bg:.2} < {min_muted}"
                        );
                        let btn_fg = contrast_ratio(pal.on_accent, pal.accent, pal.card_bg);
                        assert!(
                            btn_fg >= 4.5,
                            "Optical {surface}/{spectrum}/hc={hc}/mode={mode}: on_accent/accent {btn_fg:.2} < 4.5"
                        );
                        for (aname, col) in [
                            ("accent_hi", pal.accent_hi),
                            ("accent2_hi", pal.accent2_hi),
                            ("input_col", pal.input_col),
                        ] {
                            let c_card = contrast_ratio(col, pal.card_bg, pal.bg_top);
                            assert!(
                                c_card >= 4.5,
                                "Optical {surface}/{spectrum}/hc={hc}/mode={mode}: {aname}/card {c_card:.2} < 4.5"
                            );
                            let c_well = contrast_ratio(col, pal.well, pal.bg_top);
                            assert!(
                                c_well >= 4.5,
                                "Optical {surface}/{spectrum}/hc={hc}/mode={mode}: {aname}/well {c_well:.2} < 4.5"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_hsv_900_color_wcag_aa_sweep() {
        let mut tested = 0usize;
        for h_step in 0..30 {
            let h = (h_step as f32) * 12.0;
            for &s in &[0.20_f32, 0.40, 0.60, 0.80, 1.00] {
                for &v in &[0.20_f32, 0.35, 0.50, 0.65, 0.80, 1.00] {
                    let hex = crate::charts::hsv_to_hex(h, s, v);
                    tested += 1;
                    for surface in ["obsidian", "oled", "porcelain"] {
                        let pal = resolve_optical_palette(
                            surface,
                            "custom",
                            false,
                            MODE_FEM,
                            &hex,
                            &hex,
                        );
                        let acc_card = contrast_ratio(pal.accent_hi, pal.card_bg, pal.bg_top);
                        assert!(
                            acc_card >= 4.5,
                            "HSV({h:.0},{s:.2},{v:.2}) {hex} on {surface} card_bg: contrast {acc_card:.2} < 4.5"
                        );
                        let acc_well = contrast_ratio(pal.accent_hi, pal.well, pal.bg_top);
                        assert!(
                            acc_well >= 4.5,
                            "HSV({h:.0},{s:.2},{v:.2}) {hex} on {surface} well: contrast {acc_well:.2} < 4.5"
                        );
                        let btn_fg = contrast_ratio(pal.on_accent, pal.accent, pal.card_bg);
                        assert!(
                            btn_fg >= 4.5,
                            "HSV({h:.0},{s:.2},{v:.2}) {hex} on {surface} accent CTA: contrast {btn_fg:.2} < 4.5"
                        );
                    }
                }
            }
        }
        assert_eq!(tested, 900);
    }

    #[test]
    fn test_tokens_toml_ssot_matches_rust_and_theme() {
        use crate::motion::tokens;
        let toml_txt = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tokens.toml"))
            .expect("read tokens.toml");
        assert!(toml_txt.contains("[surfaces.obsidian]"));
        assert!(toml_txt.contains("[surfaces.hc_dark]"));
        assert!(toml_txt.contains("[surfaces.hc_light]"));

        // Verify Obsidian/Porcelain/OLED/HC palettes come directly from generated tokens.toml constants
        let obs = resolve_optical_palette("obsidian", "fem", false, MODE_FEM, "#8b5cf6", "#2563eb");
        assert_eq!([obs.bg_top.r, obs.bg_top.g, obs.bg_top.b, obs.bg_top.a], tokens::OBS_BG_BASE_RGBA);
        assert_eq!([obs.text.r, obs.text.g, obs.text.b, obs.text.a], tokens::OBS_TEXT_PRIMARY_RGBA);
        assert_eq!([obs.accent_hi.r, obs.accent_hi.g, obs.accent_hi.b, obs.accent_hi.a], tokens::FEM_A_DARK_RGBA);

        let porc = resolve_optical_palette("porcelain", "masc", false, MODE_MASC, "#8b5cf6", "#2563eb");
        assert_eq!([porc.bg_top.r, porc.bg_top.g, porc.bg_top.b, porc.bg_top.a], tokens::POR_BG_BASE_RGBA);
        assert_eq!([porc.text.r, porc.text.g, porc.text.b, porc.text.a], tokens::POR_TEXT_PRIMARY_RGBA);
        assert_eq!([porc.accent_hi.r, porc.accent_hi.g, porc.accent_hi.b, porc.accent_hi.a], tokens::MASC_B_LIGHT_RGBA);

        let oled = resolve_optical_palette("oled", "auto", false, MODE_FEM, "#8b5cf6", "#2563eb");
        assert_eq!([oled.bg_top.r, oled.bg_top.g, oled.bg_top.b, oled.bg_top.a], tokens::OLED_BG_BASE_RGBA);

        let hc_dark = resolve_optical_palette("obsidian", "auto", true, MODE_FEM, "#8b5cf6", "#2563eb");
        assert_eq!([hc_dark.bg_top.r, hc_dark.bg_top.g, hc_dark.bg_top.b, hc_dark.bg_top.a], tokens::HC_DARK_BG_BASE_RGBA);
        let hc_light = resolve_optical_palette("porcelain", "auto", true, MODE_FEM, "#8b5cf6", "#2563eb");
        assert_eq!([hc_light.bg_top.r, hc_light.bg_top.g, hc_light.bg_top.b, hc_light.bg_top.a], tokens::HC_LIGHT_BG_BASE_RGBA);
    }

    #[test]
    fn test_osc_single_and_recursive_bundle() {
        let msg1 = rosc::encoder::encode(&rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/n3k0/preset".into(),
            args: vec![rosc::OscType::String("Strong".into())],
        }))
        .unwrap();
        let parsed = parse_osc_packets(&msg1);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "/n3k0/preset");
        assert_eq!(parsed[0].1, vec![OscArg::Str("Strong".into())]);

        let bundle = rosc::encoder::encode(&rosc::OscPacket::Bundle(rosc::OscBundle {
            timetag: rosc::OscTime { seconds: 0, fractional: 1 },
            content: vec![
                rosc::OscPacket::Message(rosc::OscMessage {
                    addr: "/n3k0/mute".into(),
                    args: vec![rosc::OscType::Bool(true)],
                }),
                rosc::OscPacket::Bundle(rosc::OscBundle {
                    timetag: rosc::OscTime { seconds: 0, fractional: 1 },
                    content: vec![rosc::OscPacket::Message(rosc::OscMessage {
                        addr: "/avatar/change".into(),
                        args: vec![rosc::OscType::String("avtr_123".into())],
                    })],
                }),
            ],
        }))
        .unwrap();
        let out = parse_osc_packets(&bundle);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, "/n3k0/mute");
        assert_eq!(out[1].0, "/avatar/change");
    }

    #[test]
    fn test_ipc_roundtrip_and_http_csrf_guard() {
        #[cfg(windows)]
        let ep = format!(r"\\.\pipe\n3k0-ipc-ut-{}", std::process::id());
        #[cfg(not(windows))]
        let ep = std::env::temp_dir()
            .join(format!("n3k0-ipc-ut-{}", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_c = seen.clone();

        let status_fn = Arc::new(|| json!({ "version": VERSION, "live": false, "preset": "Medium" }));
        let cmd_fn = Arc::new(move |cmd: String| {
            seen_c.lock().unwrap().push(cmd.clone());
            if cmd == "preset Bad" {
                (false, "unknown preset".to_string())
            } else {
                (true, "ok".to_string())
            }
        });

        let mut ipc = LocalIpcServer::start_at(ep.clone(), status_fn.clone(), cmd_fn.clone())
            .expect("start ipc");
        let st = send_ipc_command_to(&ep, "status", 1000).expect("status reply");
        assert!(st.contains("\"preset\":\"Medium\""));
        let bad = send_ipc_command_to(&ep, "preset Bad", 1000).expect("bad reply");
        assert!(bad.contains("\"ok\":false"));
        ipc.stop();

        // HTTP API + CSRF + payload limit + busy-port preservation
        let mut api = LocalApiServer::new(status_fn, cmd_fn);
        assert!(api.start(0));
        let port = api.port();
        assert!(port > 0);

        // GET /status
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("200 OK") && resp.contains("\"preset\":\"Medium\""));

        // POST /cmd with cross-site Origin -> 403 Forbidden
        let mut s2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s2.write_all(
            b"POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nContent-Length: 6\r\nConnection: close\r\n\r\ntoggle",
        )
        .unwrap();
        let mut resp2 = String::new();
        s2.read_to_string(&mut resp2).unwrap();
        assert!(resp2.contains("403") && resp2.contains("forbidden_origin"));

        // POST /cmd valid local -> 200 OK
        let mut s3 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s3.write_all(
            b"POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 13\r\nConnection: close\r\n\r\npreset Medium",
        )
        .unwrap();
        let mut resp3 = String::new();
        s3.read_to_string(&mut resp3).unwrap();
        assert!(resp3.contains("200 OK") && resp3.contains("\"ok\":true"));

        api.stop();
    }

    #[test]
    fn test_wav_io_peaks_and_paired_dry() {
        let dir = std::env::temp_dir().join(format!("n3k0-wav-ut-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let wet = dir.join("test-20261223-120000.wav");
        let dry = dir.join("test-20261223-120000-original.wav");
        let aud = dir.join("audition-20261223-120000-120005-123.wav");

        let sr = 48000usize;
        let samples: Vec<f32> = (0..sr)
            .map(|i| 0.45 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / sr as f32).sin())
            .collect();
        write_wav_16bit_48k_mono(&wet, &samples).unwrap();
        write_wav_16bit_48k_mono(&dry, &samples).unwrap();
        write_wav_16bit_48k_mono(&aud, &samples).unwrap();

        let decoded = decode_audio_symphonia(&wet).unwrap();
        assert_eq!(decoded.len(), sr);
        let (peaks, dur) = extract_wav_peaks(&wet, 80);
        assert_eq!(peaks.len(), 80);
        assert!((dur - 1.0).abs() < 0.02);
        assert!(peaks[10] > 0.35 && peaks[10] <= 0.50);

        assert_eq!(find_paired_dry(&wet), Some(dry.clone()));
        assert_eq!(find_paired_dry(&aud), Some(dry.clone()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_c11_inprocess_offline_dsp_clean_output() {
        // Synthesize 1.0s voiced pulse-train-like harmonic tone at 130 Hz and process through C11 engine
        let sr = 48000usize;
        let mut input = vec![0.0f32; sr];
        for (i, sample) in input.iter_mut().enumerate() {
            let t = i as f32 / sr as f32;
            let f0 = 130.0f32;
            let mut v = 0.0f32;
            for k in 1..=10 {
                v += (2.0 * std::f32::consts::PI * f0 * k as f32 * t).sin() / (k as f32);
            }
            *sample = 0.25 * v;
        }
        let p = preset_by_name(MODE_FEM, "Medium");
        let mut params: Vec<(String, f64)> = p.values.iter().map(|&(k, v)| (k.to_string(), v)).collect();
        params.push(("voice_mode".into(), MODE_FEM as f64));
        params.push(("pitch_mode".into(), PITCH_FIXED as f64));
        params.push(("pitch_st".into(), 6.0));
        let req = OfflineProcessRequest {
            input_f32: input,
            low_latency: false,
            f0_init: 0.0,
            timbre_init: 0.0,
            h12_init: None,
            conf_init: 0.0,
            params,
            ..Default::default()
        };

        let (out, lat_samples) = process_offline_f32(&req).expect("offline DSP failed");
        assert!(lat_samples < sr as u32);
        assert_eq!(out.len(), sr);
        assert!(out.iter().all(|x| x.is_finite()), "output contains NaN/Inf");
        let rms: f32 = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
        assert!(rms > 0.02 && rms < 0.9, "unexpected output RMS: {rms}");
    }

    #[test]
    fn test_helpers_semver_redaction_tray_vmic() {
        assert!(parse_semver("4.0.0") > parse_semver("3.1.0"));
        assert!(parse_semver("4.0.0") > parse_semver("4.0.0-rc1"));
        assert!(is_own_virtual_mic("N3K0_VoiceChanger_Mic"));
        assert!(is_own_virtual_mic("N3K0_VoiceChanger_Sink.monitor"));
        assert!(!is_own_virtual_mic("alsa_input.usb-generic"));
        let (rgba, w, h) = build_tray_rgba(&TrayState { live: true, ..Default::default() });
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            let h = home.trim();
            if h.len() > 1 {
                let sample = format!("err at {h}/secret.wav");
                let red = redact_sensitive(&sample);
                assert!(red.contains("<HOME>"), "expected <HOME> redaction, got: {red}");
                assert!(!red.contains(h), "raw home path leaked: {red}");
            }
        }
        if let Ok(user) = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .or_else(|_| std::env::var("LOGNAME"))
        {
            let u = user.trim();
            if u.len() >= 2 {
                let sample = format!("path /tmp/{u}/voice.wav");
                let red = redact_sensitive(&sample);
                assert!(red.contains("/<USER>/"), "expected /<USER>/ redaction, got: {red}");
                let apps = vec![format!("App /tmp/{u}/client")];
                let rep = crate::integrations::build_diagnostics_report(
                    &crate::config::AppPaths::resolve(),
                    &AppConfig::default(),
                    "idle",
                    &crate::engine_ffi::FullTelemetry::default(),
                    &apps,
                    &[],
                );
                assert!(rep.contains("/<USER>/"), "expected connected_apps redaction in report");
            }
        }
        let mac_red = redact_sensitive("bluez_input.AA_BB_CC_DD_EE_FF");
        assert_eq!(mac_red, "bluez_input.<MAC>");
        let _ = PITCH_AUTO;
    }

    #[test]
    fn test_http_dns_rebinding_and_sec_fetch_site_guards() {
        let status_fn = Arc::new(|| json!({ "version": VERSION, "live": false }));
        let cmd_fn = Arc::new(|_cmd: String| (true, "ok".to_string()));
        let mut api = LocalApiServer::new(status_fn, cmd_fn);
        assert!(api.start(0));
        let port = api.port();

        // DNS rebinding via Host header on GET /status -> 403
        let mut s1 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s1.write_all(b"GET /status HTTP/1.1\r\nHost: rebind.attacker.example\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut r1 = String::new();
        s1.read_to_string(&mut r1).unwrap();
        assert!(r1.contains("403"), "expected 403 for non-loopback Host, got: {r1}");

        // DNS rebinding via Host header on POST /cmd -> 403
        let mut s2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s2.write_all(b"POST /cmd HTTP/1.1\r\nHost: evil.local\r\nContent-Length: 6\r\nConnection: close\r\n\r\ntoggle")
            .unwrap();
        let mut r2 = String::new();
        s2.read_to_string(&mut r2).unwrap();
        assert!(r2.contains("403"), "expected 403 for evil Host on POST, got: {r2}");

        // Sec-Fetch-Site: cross-site on POST /cmd -> 403
        let mut s3 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s3.write_all(b"POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nSec-Fetch-Site: cross-site\r\nContent-Length: 6\r\nConnection: close\r\n\r\ntoggle")
            .unwrap();
        let mut r3 = String::new();
        s3.read_to_string(&mut r3).unwrap();
        assert!(r3.contains("403"), "expected 403 for Sec-Fetch-Site: cross-site, got: {r3}");

        // Sec-Fetch-Site: same-site on POST /cmd -> 403
        let mut s4 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s4.write_all(b"POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nSec-Fetch-Site: same-site\r\nContent-Length: 6\r\nConnection: close\r\n\r\ntoggle")
            .unwrap();
        let mut r4 = String::new();
        s4.read_to_string(&mut r4).unwrap();
        assert!(r4.contains("403"), "expected 403 for Sec-Fetch-Site: same-site, got: {r4}");

        // Valid loopback Host with port + Sec-Fetch-Site: same-origin -> 200
        let mut s5 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req5 = format!(
            "POST /cmd HTTP/1.1\r\nHost: localhost:{port}\r\nSec-Fetch-Site: same-origin\r\nContent-Length: 6\r\nConnection: close\r\n\r\ntoggle"
        );
        s5.write_all(req5.as_bytes()).unwrap();
        let mut r5 = String::new();
        s5.read_to_string(&mut r5).unwrap();
        assert!(r5.contains("200 OK"), "expected 200 OK for same-origin localhost, got: {r5}");

        // POST /cmd with plain-text "status" and JSON {"cmd":"status"} must return live StatusSnapshot JSON
        let mut s6 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req6 = format!(
            "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 6\r\nConnection: close\r\n\r\nstatus"
        );
        s6.write_all(req6.as_bytes()).unwrap();
        let mut r6 = String::new();
        s6.read_to_string(&mut r6).unwrap();
        assert!(r6.contains("200 OK"), "POST /cmd status failed: {r6}");
        assert!(r6.contains(r#""live":false"#) && r6.contains(VERSION), "POST /cmd status did not return live snapshot: {r6}");

        let body7 = r#"{"cmd":"status"}"#;
        let mut s7 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req7 = format!(
            "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body7}",
            body7.len()
        );
        s7.write_all(req7.as_bytes()).unwrap();
        let mut r7 = String::new();
        s7.read_to_string(&mut r7).unwrap();
        assert!(r7.contains("200 OK") && r7.contains(r#""live":false"#), "POST /cmd JSON status failed: {r7}");

        api.stop();
    }

    #[test]
    fn test_security_edge_cases_hex_wav_charts_profile() {
        // 1. Non-ASCII parse_hex must never panic on char boundary
        assert!(parse_hex("#a\u{1f49c}a").is_none());
        assert!(parse_hex("#\u{00e9}\u{00e9}\u{00e9}").is_none());
        assert!(parse_hex("#ff00aa").is_some());

        // 2. WAV decoder guards: 0-frame WAV and bogus sample rate
        let dir = std::env::temp_dir().join(format!("n3k0-wav-edge-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let empty_wav = dir.join("empty.wav");
        write_wav_16bit_48k_mono(&empty_wav, &[]).unwrap();
        assert!(decode_audio_symphonia(&empty_wav).is_err(), "0-frame WAV must fail cleanly");

        // Hand-craft a WAV with sample_rate = 1 Hz (must be rejected)
        let bad_sr = dir.join("bad_sr.wav");
        let mut raw = Vec::new();
        raw.extend_from_slice(b"RIFF");
        raw.extend_from_slice(&38u32.to_le_bytes());
        raw.extend_from_slice(b"WAVEfmt ");
        raw.extend_from_slice(&16u32.to_le_bytes());
        raw.extend_from_slice(&1u16.to_le_bytes()); // PCM
        raw.extend_from_slice(&1u16.to_le_bytes()); // mono
        raw.extend_from_slice(&1u32.to_le_bytes()); // sample_rate = 1 Hz (invalid!)
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&2u16.to_le_bytes());
        raw.extend_from_slice(&16u16.to_le_bytes());
        raw.extend_from_slice(b"data");
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&0i16.to_le_bytes());
        std::fs::write(&bad_sr, &raw).unwrap();
        assert!(decode_audio_symphonia(&bad_sr).is_err(), "1 Hz WAV must fail cleanly");

        // 3. import_full_profile strips machine-local paths (including UNC) and caps file size
        let prof_path = dir.join("malicious.n3k0profile");
        let payload = json!({
            "format": "n3k0profile",
            "version": VERSION,
            "settings": {
                "preset": "Strong",
                "input_device": "attacker_mic",
                "monitor_device": "N3K0_VoiceChanger_Sink",
                "mon_enable": true,
                "prev_default_source": "evil_src",
                "rvc_enable": true,
                "rvc_ep": 2,
                "rvc_voice_path": "\\\\attacker.smb\\share\\steal.onnx",
                "rvc_voice2_path": "/etc/passwd",
                "rvc_index_path": "\\\\attacker.smb\\share\\steal.index",
                "app_profiles": { "Discord": "Strong" },
                "persona_profiles": {
                    "v.onnx": {
                        "rvc_pitch_st": 4.0,
                        "rvc_index_path": "\\\\attacker.smb\\share\\leak.index"
                    }
                },
                "rvc_chunk_ms": i32::MIN
            }
        });
        std::fs::write(&prof_path, serde_json::to_vec(&payload).unwrap()).unwrap();
        let imported = import_full_profile(&prof_path).expect("import valid profile");
        assert!(imported.get("input_device").is_none());
        assert!(imported.get("monitor_device").is_none());
        assert!(imported.get("mon_enable").is_none());
        assert!(imported.get("prev_default_source").is_none());
        assert!(imported.get("rvc_enable").is_none());
        assert!(imported.get("rvc_ep").is_none());
        assert!(imported.get("rvc_voice_path").is_none());
        assert!(imported.get("rvc_voice2_path").is_none());
        assert!(imported.get("rvc_index_path").is_none());
        assert!(imported.get("app_profiles").is_none());
        for k in ["mon_enable", "rvc_enable", "rvc_ep", "app_profiles"] {
            assert!(
                crate::config::HOST_LOCAL_STRIP_KEYS.contains(&k),
                "HOST_LOCAL_STRIP_KEYS missing {k}"
            );
        }
        assert!(imported["persona_profiles"]["v.onnx"].get("rvc_index_path").is_none());
        let scfg = sanitize(Some(&imported));
        assert_eq!(scfg.preset, "Strong");
        assert_eq!(scfg.rvc_chunk_ms, 80); // i32::MIN clamped safely via abs_diff

        // Also test monitor_device virtual sink rejection directly in sanitize()
        let virt_mon = sanitize(Some(&json!({ "monitor_device": "N3K0_VoiceChanger_Sink" })));
        assert!(virt_mon.monitor_device.is_empty());

        let _ = std::fs::remove_dir_all(&dir);

        // 4. Charts never panic on tiny (0x0, 1x1, 32x32) or HiDPI dimensions; huge clamp verified on make_pixmap + render_logo
        let pal = resolve_optical_palette("obsidian", "auto", false, MODE_FEM, "#8b5cf6", "#2563eb");
        let pg = crate::charts::PitchGraphState::default();
        let eq = crate::charts::EqCanvasState::default();
        let vs = crate::charts::VowelSpaceState::default();
        let sc = crate::charts::SignalChainState::default();
        let wf = crate::charts::WaveformState::default();
        for &(w, h) in &[(0u32, 0u32), (1, 1), (32, 32)] {
            let _ = pg.render_hidpi(w, h, 2.0, &pal);
            let _ = eq.render_hidpi(w, h, 2.0, &pal);
            let _ = vs.render_hidpi(w, h, 2.0, &pal);
            let _ = sc.render_hidpi(w, h, 2.0, &pal);
            let _ = wf.render_hidpi(w, h, 2.0, &pal);
            let _ = crate::charts::render_vocal_weight_hidpi(w, h, 2.0, 8.0, 1.5, true, true, &pal);
            let _ = crate::charts::render_resonance_bar_hidpi(w, h, 2.0, 1340.0, 520.0, 1850.0, &pal);
            let _ = crate::charts::render_level_meter_hidpi(w, h, 2.0, -20.0, -10.0, true, Some(-50.0), true, pal.accent, pal.accent2, &pal);
        }
        let clamped_pm = crate::charts::make_pixmap(99999, 99999, 16, 16).expect("clamped pixmap");
        assert_eq!(clamped_pm.width(), 4096);
        assert_eq!(clamped_pm.height(), 4096);

        // 4b. Hotkey parser, HSV picker, and MeterSmoother unit checks
        assert_eq!(crate::integrations::parse_hotkey_binding("Ctrl+Alt+Space"), Some((0x0003, 0x20)));
        assert_eq!(crate::integrations::parse_hotkey_binding("Ctrl+Shift+F5"), Some((0x0006, 0x74)));
        assert_eq!(crate::integrations::parse_hotkey_binding("Space"), None); // modifier required
        let (h, s, v) = crate::charts::hex_to_hsv("#8b5cf6");
        assert_eq!(crate::charts::hsv_to_hex(h, s, v), "#8b5cf6");
        let mut ms = crate::charts::MeterSmoother::default();
        ms.update(-12.0, -0.1);
        assert!(ms.clipped);
        ms.clear_clip();
        assert!(!ms.clipped);
        assert!((crate::charts::meter_x_to_gate_db(50.0, 100.0) - (-40.0)).abs() <= 1.0);
        assert_eq!(crate::config::parse_param_text("formant", "1.22×"), Some(1.22));
        assert_eq!(crate::config::parse_param_text("light", "35%"), Some(0.35));
        assert_eq!(crate::config::parse_param_text("target_hz", "195 Hz"), Some(195.0));
        assert_eq!(crate::config::parse_param_text("body", "-3.5 dB"), Some(-3.5));
        assert!(crate::config::parse_param_text("formant", "not-a-num").is_none());
        let win_cfg = sanitize(Some(&json!({ "window_w": 99999, "window_h": 50, "window_maximized": true })));
        assert_eq!(win_cfg.window_w, crate::config::MAX_WINDOW_WIDTH);
        assert_eq!(win_cfg.window_h, crate::config::MIN_WINDOW_HEIGHT);
        assert!(win_cfg.window_maximized);
        let min_win_cfg = sanitize(Some(&json!({ "window_w": 800, "full_width": 800, "window_h": 679 })));
        assert_eq!(min_win_cfg.window_w, crate::config::MIN_FULL_WIDTH);
        assert_eq!(min_win_cfg.full_width, crate::config::MIN_FULL_WIDTH);
        assert_eq!(min_win_cfg.window_h, crate::config::MIN_WINDOW_HEIGHT);
        // Boundary round-trip: min (1120x680), ultrawide/4K (3840x2160), max (4096x2160) survive save/load intact
        for &(bw, bh) in &[(1120, 680), (3840, 2160), (4096, 2160)] {
            let mut rt_cfg = AppConfig {
                window_w: bw,
                full_width: bw,
                window_h: bh,
                ..Default::default()
            };
            let rt_dir = std::env::temp_dir().join(format!("n3k0-cfg-rt-{}-{bw}", std::process::id()));
            let mut rt_paths = crate::config::AppPaths::resolve();
            rt_paths.config_dir = rt_dir.clone();
            rt_paths.config_path = rt_dir.join("config.json");
            crate::config::save_config_with_gen(&rt_paths, &rt_cfg, None).expect("save_config");
            rt_cfg = crate::config::load_config(&rt_paths);
            let _ = std::fs::remove_dir_all(&rt_dir);
            assert_eq!(rt_cfg.window_w, bw);
            assert_eq!(rt_cfg.full_width, bw);
            assert_eq!(rt_cfg.window_h, bh);
        }
        // Oversized config.json (>8 MiB) must be safely ignored without panicking/OOM
        let big_dir = std::env::temp_dir().join(format!("n3k0-cfg-big-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&big_dir);
        let mut big_paths = crate::config::AppPaths::resolve();
        big_paths.config_dir = big_dir.clone();
        big_paths.config_path = big_dir.join("config.json");
        std::fs::write(&big_paths.config_path, vec![b' '; 8 * 1024 * 1024 + 64]).unwrap();
        let big_cfg = crate::config::load_config(&big_paths);
        assert_eq!(big_cfg.preset, "Medium");
        let _ = std::fs::remove_dir_all(&big_dir);
        // HiDPI HSV pickers render cleanly at 2x DPR and hue 360.0 doesn't panic or wrap
        let _ = crate::charts::render_hsv_sv_box_hidpi(404, 136, 2.0, 360.0, 1.0, 1.0);
        let _ = crate::charts::render_hsv_hue_bar_hidpi(404, 20, 2.0, 360.0);
        // EqCanvasState renders cleanly at compact 140px height with heavy De-Ess cut
        let mut eq_deess = crate::charts::EqCanvasState::default();
        eq_deess.gains[2] = -8.0;
        let _ = eq_deess.render_hidpi(400, 140, 2.0, &pal);
        // Share code preserves pitch_mode & auto_formant
        let payload_sc = json!({
            "name": "FixedCustom",
            "mode": MODE_FEM,
            "pitch_mode": PITCH_FIXED,
            "auto_formant": false,
            "formant": 1.19
        });
        let code = encode_share_code(&payload_sc).unwrap();
        let dec = decode_share_code(&code).unwrap();
        assert_eq!(dec["pitch_mode"].as_i64(), Some(PITCH_FIXED as i64));
        assert_eq!(dec["auto_formant"].as_bool(), Some(false));
        // Symphonia audio decoder roundtrip on a 48 kHz WAV
        let sym_dir = std::env::temp_dir().join(format!("n3k0-symphonia-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&sym_dir);
        let sym_wav = sym_dir.join("tone.wav");
        let tone: Vec<f32> = (0..4800).map(|i| 0.25 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 48000.0).sin()).collect();
        write_wav_16bit_48k_mono(&sym_wav, &tone).unwrap();
        let decoded = crate::audio_sys::decode_audio_to_48k_mono(&sym_wav).expect("symphonia decode WAV");
        assert_eq!(decoded.len(), tone.len());
        let _ = std::fs::remove_dir_all(&sym_dir);

        // 5. Verify ureq WebPki TLS agent initializes cleanly without panicking (rustls-webpki-roots)
        let _agent = crate::integrations::build_http_agent(20, 1800)
            .expect("ureq WebPki TLS agent must build without panic");

        // 6. Verify PRESET_KEYS strictly excludes hardware/safety gain & gate parameters
        for forbidden in ["input_gain", "makeup", "mon_gain", "gate", "wet", "denoise", "hnm"] {
            assert!(
                !crate::config::PRESET_KEYS.contains(&forbidden),
                "PRESET_KEYS must not include safety/hardware key {forbidden}"
            );
        }
    }

    #[test]
    fn test_win_audio_zip_extraction_and_security_guards() {
        use flate2::write::DeflateEncoder;
        use flate2::{Compression, Crc};
        use crate::audio_sys::{is_virtual_audio_name, match_endpoint_by_name};
        use crate::vbcable::{
            extract_zip_safe, VBCABLE_ATTRIBUTION, VBCABLE_DOWNLOAD_URL, VBCABLE_SHA256,
        };

        // Helper to build minimal valid ZIP archives in memory (Store or Deflate)
        fn build_zip(entries: &[(&str, &[u8], u16, u32, u16)]) -> Vec<u8> {
            let mut out = Vec::new();
            let mut cd = Vec::new();
            for &(name, data, method, ext_attr, flags) in entries {
                let lfh_off = out.len() as u32;
                let mut crc = Crc::new();
                crc.update(data);
                let crc_val = crc.sum();
                let payload = if method == 8 {
                    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                    enc.write_all(data).unwrap();
                    enc.finish().unwrap()
                } else {
                    data.to_vec()
                };
                // Local file header
                out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
                out.extend_from_slice(&20u16.to_le_bytes());
                out.extend_from_slice(&flags.to_le_bytes());
                out.extend_from_slice(&method.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
                out.extend_from_slice(&crc_val.to_le_bytes());
                out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(&(name.len() as u16).to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(&payload);

                // Central directory entry
                cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
                cd.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // Unix made-by
                cd.extend_from_slice(&20u16.to_le_bytes());
                cd.extend_from_slice(&flags.to_le_bytes());
                cd.extend_from_slice(&method.to_le_bytes());
                cd.extend_from_slice(&0u32.to_le_bytes());
                cd.extend_from_slice(&crc_val.to_le_bytes());
                cd.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
                cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
                cd.extend_from_slice(&0u16.to_le_bytes()); // extra
                cd.extend_from_slice(&0u16.to_le_bytes()); // comment
                cd.extend_from_slice(&0u16.to_le_bytes()); // disk
                cd.extend_from_slice(&0u16.to_le_bytes()); // int attr
                cd.extend_from_slice(&ext_attr.to_le_bytes());
                cd.extend_from_slice(&lfh_off.to_le_bytes());
                cd.extend_from_slice(name.as_bytes());
            }
            let cd_off = out.len() as u32;
            let cd_sz = cd.len() as u32;
            out.extend_from_slice(&cd);
            // EOCD
            out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
            out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
            out.extend_from_slice(&cd_sz.to_le_bytes());
            out.extend_from_slice(&cd_off.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out
        }

        // 1. Valid multi-entry Store + Deflate archive extracts cleanly
        let dir = std::env::temp_dir().join(format!("n3k0-zip-ut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let good_zip = build_zip(&[
            ("readme.txt", b"VB-CABLE test readme", 0, 0, 0),
            ("sub/driver.inf", b"[Version]\nSignature=\"$Windows NT$\"\n", 8, 0, 0),
        ]);
        let files = extract_zip_safe(&good_zip, &dir).expect("valid zip must extract");
        assert_eq!(files.len(), 2);
        assert_eq!(std::fs::read(dir.join("readme.txt")).unwrap(), b"VB-CABLE test readme");
        assert!(std::fs::read_to_string(dir.join("sub/driver.inf")).unwrap().contains("Windows NT"));
        let _ = std::fs::remove_dir_all(&dir);

        // 2. ZIP-slip, absolute paths, drive letters, Windows reserved names, symlinks, encrypted -> REJECTED
        for bad_name in [
            "../evil.exe",
            "a/../../evil.exe",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "dir\\file.txt",
            "CON.txt",
            "CON .txt",
            "sub/NUL",
            "sub/NUL .inf",
        ] {
            let z = build_zip(&[(bad_name, b"x", 0, 0, 0)]);
            assert!(
                extract_zip_safe(&z, &dir).is_err(),
                "unsafe ZIP entry {bad_name:?} must be rejected"
            );
        }
        // Partial extraction cleanup: valid first file followed by unsafe second entry leaves zero files behind
        let _ = std::fs::remove_dir_all(&dir);
        let partial_zip = build_zip(&[
            ("good_first.txt", b"should be cleaned up", 0, 0, 0),
            ("../escape.txt", b"bad", 0, 0, 0),
        ]);
        assert!(extract_zip_safe(&partial_zip, &dir).is_err());
        assert!(
            !dir.join("good_first.txt").exists(),
            "partially extracted file must be cleaned up on mid-archive error"
        );
        let symlink_zip = build_zip(&[("link", b"/etc/passwd", 0, (0o120777u32) << 16, 0)]);
        assert!(extract_zip_safe(&symlink_zip, &dir).is_err(), "ZIP symlink must be rejected");
        let enc_zip = build_zip(&[("secret.bin", b"abc", 0, 0, 1)]);
        assert!(extract_zip_safe(&enc_zip, &dir).is_err(), "encrypted ZIP must be rejected");

        // 3. Corrupted CRC-32 -> REJECTED
        let mut bad_crc = build_zip(&[("a.bin", b"hello world", 8, 0, 0)]);
        // Flip a byte in the CRC field of the Central Directory entry (signature 0x02014b50)
        if let Some(cd_pos) = bad_crc.windows(4).position(|w| w == 0x0201_4b50u32.to_le_bytes()) {
            bad_crc[cd_pos + 16] ^= 0xFF;
        }
        assert!(extract_zip_safe(&bad_crc, &dir).is_err(), "bad CRC-32 must be rejected");
        let _ = std::fs::remove_dir_all(&dir);

        // 4. Windows endpoint matching & virtual audio detection
        let eps = vec![
            ("{0.0.1.00000000}.{1111}".into(), "Microphone (FIFINE K669)".into()),
            ("{0.0.1.00000000}.{2222}".into(), "CABLE Output (VB-Audio Virtual Cable)".into()),
        ];
        assert_eq!(
            match_endpoint_by_name(&eps, "sources", "microphone (fifine k669)"),
            Some("{0.0.1.00000000}.{1111}")
        );
        assert_eq!(
            match_endpoint_by_name(&eps, "sources", "{0.0.1.00000000}.{2222}"),
            Some("{0.0.1.00000000}.{2222}")
        );
        assert_eq!(
            match_endpoint_by_name(&eps, "sources", "CABLE Output"),
            Some("{0.0.1.00000000}.{2222}")
        );
        assert_eq!(match_endpoint_by_name(&eps, "sources", "Nonexistent Mic"), None);
        assert!(is_virtual_audio_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_virtual_audio_name("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(is_virtual_audio_name("Virtual Microphone (Virtual Audio Driver)"));
        assert!(!is_virtual_audio_name("Speakers (Realtek High Definition Audio)"));

        // 5. Verified official VB-Cable URL, SHA-256 & attribution constants
        assert!(VBCABLE_DOWNLOAD_URL.starts_with("https://download.vb-audio.com/"));
        assert_eq!(VBCABLE_SHA256.len(), 64);
        assert!(VBCABLE_SHA256.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(VBCABLE_ATTRIBUTION.contains("vb-cable.com"));
    }

    #[test]
    fn test_stage1_http_header_strictness_mac_redaction_and_chart_caches() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::sync::Arc;
        use std::time::Duration;

        // 1. HTTP/1.1 missing Host and duplicate Host / Content-Length must return 400 Bad Request
        let st_fn: crate::integrations::StatusProvider = Arc::new(|| serde_json::json!({ "live": false }));
        let cmd_fn: crate::integrations::CommandDispatcher = Arc::new(|_| (true, "ok".into()));
        let mut api = crate::integrations::LocalApiServer::new(st_fn, cmd_fn);
        assert!(api.start(0), "start LocalApiServer on ephemeral port");
        let port = api.port();
        assert!(port > 0);

        let send_raw = |req: &str| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            s.write_all(req.as_bytes()).expect("write");
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            resp
        };

        let missing_host = send_raw("GET /status HTTP/1.1\r\n\r\n");
        assert!(missing_host.starts_with("HTTP/1.1 400"), "missing Host must 400: {missing_host}");
        let dup_host = send_raw(&format!(
            "GET /status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: evil.test\r\n\r\n"
        ));
        assert!(dup_host.starts_with("HTTP/1.1 400"), "duplicate Host must 400: {dup_host}");
        let dup_cl = send_raw(&format!(
            "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 4\r\nContent-Length: 6\r\n\r\nping"
        ));
        assert!(dup_cl.starts_with("HTTP/1.1 400"), "duplicate Content-Length must 400: {dup_cl}");
        api.stop();

        // 2. Diagnostics MAC address redaction
        let redacted = crate::integrations::redact_sensitive(
            "Selected bluez_input.AA_BB_CC_DD_EE_FF.1 and bt 12:34:56:78:9a:bc cleanly",
        );
        assert!(!redacted.contains("AA_BB_CC_DD_EE_FF"));
        assert!(!redacted.contains("12:34:56:78:9a:bc"));
        assert!(redacted.contains("bluez_input.<MAC>.1"));

        // 3. Cached WaveformState & HSV SV box rendering across hits/misses at 2x HiDPI
        let pal = crate::theme::resolve_optical_palette("obsidian", "auto", false, 0, "", "");
        let mut wf = crate::charts::WaveformState::default();
        wf.wet_peaks = (0..120).map(|i| (i as f32 / 120.0).sin().abs()).collect();
        wf.dry_peaks = wf.wet_peaks.clone();
        wf.duration_s = 4.2;
        wf.playhead = 0.25;
        let _img1 = wf.render_hidpi(420, 118, 2.0, &pal);
        wf.playhead = 0.75;
        let _img2 = wf.render_hidpi(420, 118, 2.0, &pal);
        let _sv1 = crate::charts::render_hsv_sv_box_hidpi(200, 120, 2.0, 260.0, 0.5, 0.8);
        let _sv2 = crate::charts::render_hsv_sv_box_hidpi(200, 120, 2.0, 260.0, 0.9, 0.3);
    }

    #[test]
    fn test_stage2_instant_server_shutdown_and_zero_polling() {
        use std::sync::Arc;
        use std::time::Instant;

        // 1. LocalApiServer (HTTP) stops via self-pipe / loopback poke without polling delay
        let st_fn: crate::integrations::StatusProvider = Arc::new(|| serde_json::json!({ "live": false }));
        let cmd_fn: crate::integrations::CommandDispatcher = Arc::new(|_| (true, "ok".into()));
        let mut api = crate::integrations::LocalApiServer::new(st_fn.clone(), cmd_fn.clone());
        assert!(api.start(0));
        let t0 = Instant::now();
        api.stop();
        assert!(
            t0.elapsed().as_millis() < 500,
            "LocalApiServer stop should wake immediately (took {:?})",
            t0.elapsed()
        );

        // 2. VrchatOscListener stops immediately via self-pipe / loopback poke
        let mut osc = crate::integrations::VrchatOscListener::new(Arc::new(|_, _| {}));
        assert!(osc.start(0));
        let t1 = Instant::now();
        osc.stop();
        assert!(
            t1.elapsed().as_millis() < 500,
            "VrchatOscListener stop should wake immediately (took {:?})",
            t1.elapsed()
        );

        // 3. LocalIpcServer stops immediately via self-pipe / stop event
        #[cfg(unix)]
        let ipc_ep = {
            let p = std::env::temp_dir().join(format!("n3k0-ipc-s2-{}.sock", std::process::id()));
            let _ = std::fs::remove_file(&p);
            p.to_string_lossy().into_owned()
        };
        #[cfg(windows)]
        let ipc_ep = format!(r"\\.\pipe\n3k0-ipc-s2-{}", std::process::id());
        let mut ipc = n3k0_ipc::LocalIpcServer::start_at(ipc_ep.clone(), st_fn, cmd_fn)
            .expect("start LocalIpcServer");
        let t2 = Instant::now();
        ipc.stop();
        assert!(
            t2.elapsed().as_millis() < 500,
            "LocalIpcServer stop should wake immediately (took {:?})",
            t2.elapsed()
        );
        #[cfg(unix)]
        let _ = std::fs::remove_file(&ipc_ep);
    }

    #[test]
    fn test_pass1_http_smuggling_osc_caps_and_undo_invariants() {
        // 1. HTTP hardening: reject Transfer-Encoding, empty Host, HTTP/1.0 POST missing Host, malformed request line
        let status_fn = Arc::new(|| json!({ "version": VERSION, "live": false }));
        let cmd_fn = Arc::new(|_cmd: String| (true, "ok".to_string()));
        let mut api = LocalApiServer::new(status_fn, cmd_fn);
        assert!(api.start(0));
        let port = api.port();

        let send_raw = |raw: &[u8]| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(raw).unwrap();
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            resp
        };

        let r_te = send_raw(b"POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n");
        assert!(r_te.contains("400"), "Transfer-Encoding must return 400, got: {r_te}");

        let r_empty_host = send_raw(b"GET /status HTTP/1.1\r\nHost:   \r\nConnection: close\r\n\r\n");
        assert!(r_empty_host.contains("400"), "empty Host must return 400, got: {r_empty_host}");

        let r_http10_post = send_raw(b"POST /cmd HTTP/1.0\r\nContent-Length: 6\r\n\r\ntoggle");
        assert!(
            r_http10_post.contains("400") && r_http10_post.contains("missing_host"),
            "HTTP/1.0 POST without Host must return 400 missing_host, got: {r_http10_post}"
        );

        let r_bad_req = send_raw(b"GET /status\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(r_bad_req.contains("400"), "2-token request line must return 400, got: {r_bad_req}");

        let r_nocolon = send_raw(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\nBadHeaderLine\r\n\r\n");
        assert!(r_nocolon.contains("400"), "header without colon must return 400, got: {r_nocolon}");

        let r_plus_cl = send_raw(b"POST /cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: +6\r\n\r\ntoggle");
        assert!(r_plus_cl.contains("400"), "Content-Length with '+' must return 400, got: {r_plus_cl}");

        let upper_origin_req = format!(
            "POST /cmd HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: HTTP://LOCALHOST:{port}\r\nContent-Length: 6\r\nConnection: close\r\n\r\ntoggle"
        );
        let r_upper_origin = send_raw(upper_origin_req.as_bytes());
        assert!(r_upper_origin.contains("200"), "uppercase localhost Origin must be accepted, got: {r_upper_origin}");
        api.stop();

        // 2. OSC iterative #bundle depth cap, bracket depth cap, non-',' rosc bypass guard & packet-size cap
        let mut deep_bundle = b"/n3k0/toggle\0\0\0\0,\0\0\0".to_vec();
        for _ in 0..12 {
            let mut wrap = Vec::with_capacity(20 + deep_bundle.len());
            wrap.extend_from_slice(b"#bundle\0");
            wrap.extend_from_slice(&[0u8; 8]);
            wrap.extend_from_slice(&(deep_bundle.len() as u32).to_be_bytes());
            wrap.extend_from_slice(&deep_bundle);
            deep_bundle = wrap;
        }
        assert!(
            crate::integrations::parse_osc_packets(&deep_bundle).is_empty(),
            "12-level nested #bundle must be capped cleanly"
        );
        let deep_brackets = b"/n3k0/test\0\0,[[[]]]\0";
        assert!(
            crate::integrations::parse_osc_packets(deep_brackets).is_empty(),
            "3-level OSC array nesting must be rejected before rosc decode"
        );
        // Pass 2 security regression: non-',' prefix must NOT bypass osc_leaf_is_safe into rosc::decode_udp!
        let mut bad_prefix_brackets = b"/a\0\0X".to_vec();
        bad_prefix_brackets.extend(std::iter::repeat_n(b'[', 100));
        bad_prefix_brackets.extend(std::iter::repeat_n(b']', 100));
        bad_prefix_brackets.extend_from_slice(b"\0\0\0");
        assert!(
            crate::integrations::parse_osc_packets(&bad_prefix_brackets).is_empty(),
            "non-',' type-tag prefix must be rejected before rosc decode"
        );
        let oversized = vec![0u8; 5000];
        assert!(crate::integrations::parse_osc_packets(&oversized).is_empty());
        let valid_msg = b"/n3k0/toggle\0\0\0\0,\0\0\0";
        let parsed = crate::integrations::parse_osc_packets(valid_msg);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "/n3k0/toggle");

        // 3. UndoHistory coalesced no-op pop, drop_rvc_entries & full field-by-field diffing
        use crate::app::core::{ConfigUndoSnap, UndoApplied, UndoEntry, UndoHistory};
        let mut h = UndoHistory::default();
        let now = std::time::Instant::now();
        h.push(UndoEntry::Param { key: "formant".into(), before: 1.19, after: 1.25, at: now });
        assert!(h.can_undo());
        // Coalescing back to original before-value pops the no-op entry
        h.push(UndoEntry::Param { key: "formant".into(), before: 1.25, after: 1.19, at: now });
        assert!(!h.can_undo(), "coalescing back to before value should pop no-op entry");

        let s_dsp_a = ConfigUndoSnap::capture(&AppConfig::default());
        let mut cfg_dsp = AppConfig { formant: 1.24, ..AppConfig::default() };
        let s_dsp_b = ConfigUndoSnap::capture(&cfg_dsp);
        h.push_snapshot(s_dsp_a, s_dsp_b);
        h.push(UndoEntry::RvcParam { key: "rvc_pitch".into(), before: 0.0, after: 4.0, at: now });
        let mut cfg_rvc = AppConfig::default();
        let s_rvc_a = ConfigUndoSnap::capture(&cfg_rvc);
        cfg_rvc.rvc_enable = true;
        let s_rvc_b = ConfigUndoSnap::capture(&cfg_rvc);
        h.push_snapshot(s_rvc_a, s_rvc_b);
        h.drop_rvc_entries();
        // Simulate switching to Voice B & enabling Hybrid FlashSR before undoing pure-DSP snapshot
        cfg_dsp.rvc_pitch_st = -3.5;
        cfg_dsp.neural_polish = true;
        assert!(h.can_undo(), "pure-DSP snapshot should survive drop_rvc_entries");
        let kept = h.undo(&mut cfg_dsp).expect("pure-DSP entry");
        assert_eq!(
            kept,
            UndoApplied::FullSnapshot {
                persona_changed: false,
                rvc_enable_changed: false,
            }
        );
        assert!(
            (cfg_dsp.rvc_pitch_st - (-3.5)).abs() < 1e-6,
            "pure-DSP undo must not clobber Voice B's rvc_pitch_st"
        );
        assert!(
            cfg_dsp.neural_polish,
            "field-by-field diff undo must not clobber unrelated neural_polish flag"
        );
        assert!(!h.can_undo(), "all RVC/Persona undo entries should have been dropped");

        // 4. Cross-platform Unicode case-insensitive redaction (Windows home/user paths)
        let uni_red = crate::integrations::redact_sensitive_with_env(
            r"failed opening c:\users\jürgen\Music\take.wav and D:\cache\JÜRGEN\tmp",
            &[r"C:\Users\Jürgen"],
            &["Jürgen"],
            true,
        );
        assert_eq!(uni_red, r"failed opening <HOME>\Music\take.wav and D:\cache\<USER>\tmp");

        // 5. Concurrent save_config serialization & stale-generation skip
        let dir = std::env::temp_dir().join(format!("n3k0-save-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = crate::config::AppPaths::with_override_dir(&dir);
        let g_old = crate::config::next_save_config_gen();
        let _g_new = crate::config::next_save_config_gen();
        let cfg_new = AppConfig { formant: 1.27, ..AppConfig::default() };
        crate::config::save_config_with_gen(&paths, &cfg_new, None).expect("save newer config");
        let cfg_stale = AppConfig { formant: 0.91, ..AppConfig::default() };
        crate::config::save_config_with_gen(&paths, &cfg_stale, Some(g_old))
            .expect("stale gen should no-op cleanly");
        let loaded = crate::config::load_config(&paths);
        assert!(
            (loaded.formant - 1.27).abs() < 1e-6,
            "stale save generation must not overwrite newer config.json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_stage3_ffi_abi_layout_and_param_id_ssot() {
        let c_lay = crate::engine_ffi::c11_abi_layout();
        let r_lay = crate::engine_ffi::rust_abi_layout();
        assert_eq!(c_lay.tel_size, r_lay.tel_size, "FullTelemetry size mismatch");
        assert_eq!(c_lay.off_size, r_lay.off_size, "OfflineStats size mismatch");
        assert_eq!(c_lay.cfg_size, r_lay.cfg_size, "N3k0HostConfig size mismatch");
        assert_eq!(c_lay.kv_size, r_lay.kv_size, "N3k0ParamKv size mismatch");
        assert_eq!(c_lay.sched_size, r_lay.sched_size, "N3k0ScheduledParam size mismatch");
        assert_eq!(
            c_lay.param_count, r_lay.param_count,
            "ParamId count mismatch between Rust and src/n3k0_params.h"
        );
        assert_eq!(c_lay.off_tel_in_db, r_lay.off_tel_in_db, "FullTelemetry::in_db offset mismatch");
        assert_eq!(
            c_lay.off_tel_rvc_state, r_lay.off_tel_rvc_state,
            "FullTelemetry::rvc_state offset mismatch"
        );
        assert_eq!(
            c_lay.off_tel_spec_post, r_lay.off_tel_spec_post,
            "FullTelemetry::spec_post offset mismatch"
        );
        assert_eq!(
            c_lay.off_off_final_lat, r_lay.off_off_final_lat,
            "OfflineStats::final_latency_samples offset mismatch"
        );
        assert_eq!(c_lay.off_off_rvc_sr, r_lay.off_off_rvc_sr, "OfflineStats::rvc_sr offset mismatch");
        assert_eq!(
            crate::engine_ffi::ParamId::ALL.len(),
            crate::engine_ffi::ParamId::COUNT,
            "ParamId::ALL must list every ParamId variant"
        );
        for (idx, &(key, id)) in crate::engine_ffi::ParamId::ALL.iter().enumerate() {
            assert_eq!(id as usize, idx, "ParamId::ALL order mismatch at {key:?}");
            assert_eq!(
                crate::engine_ffi::ParamId::from_key(key),
                Some(id),
                "Rust ParamId::from_key({key:?}) mismatch"
            );
            assert_eq!(
                crate::engine_ffi::c11_param_id_from_key(key),
                Some(id as i32),
                "C11 n3k0_param_id_from_key({key:?}) ordinal mismatch against Rust ParamId"
            );
        }
        assert_eq!(
            crate::engine_ffi::c11_param_id_from_key("__n3k0_nonexistent_param__"),
            None
        );
        for meta in crate::config::PARAMS {
            assert!(
                crate::engine_ffi::ParamId::from_key(meta.key).is_some(),
                "config::PARAMS key {:?} missing from ParamId SSOT",
                meta.key
            );
        }
    }

    #[test]
    fn test_round1_neural_sanitize_telemetry_and_zip_hardening() {
        use std::sync::atomic::AtomicBool;
        use flate2::write::DeflateEncoder;
        use flate2::{Compression, Crc};
        use std::io::Write;

        // 1. config::sanitize strict neural mutual exclusion & control-char stripping
        let raw = serde_json::json!({
            "seedvc_enable": true,
            "meanvc_enable": true,
            "rvc_enable": true,
            "pcnsf_enable": true,
            "neural_polish": true,
            "meanvc_ref_path": "/tmp/a\0b\rc\n.wav"
        });
        let cfg = sanitize(Some(&raw));
        assert!(cfg.seedvc_enable);
        assert!(!cfg.meanvc_enable && !cfg.rvc_enable && !cfg.pcnsf_enable);
        assert!(cfg.neural_polish, "Seed-VC v2 allows FlashSR air");
        assert_eq!(cfg.meanvc_ref_path, "/tmp/abc.wav");

        let raw_pc = serde_json::json!({
            "pcnsf_enable": true,
            "neural_polish": true
        });
        let cfg_pc = sanitize(Some(&raw_pc));
        assert!(cfg_pc.pcnsf_enable);
        assert!(!cfg_pc.neural_polish, "PC-NSF must clear FlashSR neural_polish");

        // 2. effective_output_f0 must NOT apply stale rvc_pitch_st to MeanVC2 / Seed-VC v2
        let cfg_zs = AppConfig {
            rvc_pitch_st: 12.0,
            rvc_auto_pitch: false,
            ..Default::default()
        };
        let mut tel = crate::engine_ffi::FullTelemetry {
            f0_hz: 130.0,
            gate_gain: 1.0,
            rvc_state: 1,
            rvc_sr: 16000, // MeanVC2
            ..Default::default()
        };
        let f_mvc = crate::domain::telemetry::effective_output_f0(&cfg_zs, &tel, false, false);
        assert!((f_mvc - 130.0).abs() < 1e-6, "MeanVC2 should not apply RVC shift: {f_mvc}");
        tel.rvc_sr = 22050; // Seed-VC v2
        let f_svc = crate::domain::telemetry::effective_output_f0(&cfg_zs, &tel, false, false);
        assert!((f_svc - 130.0).abs() < 1e-6, "Seed-VC v2 should not apply RVC shift: {f_svc}");
        tel.rvc_sr = 40000; // RVC v2
        let f_rvc = crate::domain::telemetry::effective_output_f0(&cfg_zs, &tel, false, false);
        assert!((f_rvc - 260.0).abs() < 1e-3, "RVC v2 +12 st should double F0: {f_rvc}");

        // 3. Hardened ZIP extractor (valid deflate + reject bad CRC, encrypted, symlink, trailing EOCD)
        let build_zip = |name: &[u8], payload: &[u8], method: u16, gp: u16, ver_made: u16, ext_attr: u32, bad_crc: bool, trail: &[u8]| -> Vec<u8> {
            let mut crc = Crc::new();
            crc.update(payload);
            let crc_val = if bad_crc { crc.sum() ^ 0xDEAD_BEEF } else { crc.sum() };
            let comp: Vec<u8> = if method == 8 {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(payload).unwrap();
                enc.finish().unwrap()
            } else {
                payload.to_vec()
            };
            let mut z = Vec::new();
            // LFH
            z.extend_from_slice(b"PK\x03\x04");
            z.extend_from_slice(&20u16.to_le_bytes());
            z.extend_from_slice(&gp.to_le_bytes());
            z.extend_from_slice(&method.to_le_bytes());
            z.extend_from_slice(&0u32.to_le_bytes()); // time/date
            z.extend_from_slice(&crc_val.to_le_bytes());
            z.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            z.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            z.extend_from_slice(&(name.len() as u16).to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes());
            z.extend_from_slice(name);
            z.extend_from_slice(&comp);
            let cd_off = z.len() as u32;
            // CDH
            z.extend_from_slice(b"PK\x01\x02");
            z.extend_from_slice(&ver_made.to_le_bytes());
            z.extend_from_slice(&20u16.to_le_bytes());
            z.extend_from_slice(&gp.to_le_bytes());
            z.extend_from_slice(&method.to_le_bytes());
            z.extend_from_slice(&0u32.to_le_bytes());
            z.extend_from_slice(&crc_val.to_le_bytes());
            z.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            z.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            z.extend_from_slice(&(name.len() as u16).to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes());
            z.extend_from_slice(&ext_attr.to_le_bytes());
            z.extend_from_slice(&0u32.to_le_bytes()); // lfh_off
            z.extend_from_slice(name);
            let cd_sz = (z.len() as u32) - cd_off;
            // EOCD
            z.extend_from_slice(b"PK\x05\x06");
            z.extend_from_slice(&0u32.to_le_bytes());
            z.extend_from_slice(&1u16.to_le_bytes());
            z.extend_from_slice(&1u16.to_le_bytes());
            z.extend_from_slice(&cd_sz.to_le_bytes());
            z.extend_from_slice(&cd_off.to_le_bytes());
            z.extend_from_slice(&0u16.to_le_bytes()); // comment len = 0
            z.extend_from_slice(trail);
            z
        };
        let dir = std::env::temp_dir().join(format!("n3k0-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zp = dir.join("test.zip");
        let outp = dir.join("out.onnx");
        let cancel = AtomicBool::new(false);
        let body = b"N3K0-VALID-MODEL-BYTES-0123456789";

        // Valid deflate passes
        std::fs::write(&zp, build_zip(b"sub/m.onnx", body, 8, 0, 0x0314, 0o100644 << 16, false, b"")).unwrap();
        crate::integrations::updater::extract_zip_entry_checked(&zp, "m.onnx", &outp, 1024, "", &cancel)
            .expect("valid deflate zip should pass");
        assert_eq!(std::fs::read(&outp).unwrap(), body);

        // Bad CRC rejected
        let _ = std::fs::remove_file(&outp);
        std::fs::write(&zp, build_zip(b"m.onnx", body, 8, 0, 0x0314, 0o100644 << 16, true, b"")).unwrap();
        assert!(crate::integrations::updater::extract_zip_entry_checked(&zp, "m.onnx", &outp, 1024, "", &cancel).is_err());

        // Encrypted GP bit 0 rejected
        let _ = std::fs::remove_file(&outp);
        std::fs::write(&zp, build_zip(b"m.onnx", body, 0, 0x0001, 0x0314, 0o100644 << 16, false, b"")).unwrap();
        assert!(crate::integrations::updater::extract_zip_entry_checked(&zp, "m.onnx", &outp, 1024, "", &cancel).is_err());

        // Unix symlink rejected
        let _ = std::fs::remove_file(&outp);
        std::fs::write(&zp, build_zip(b"m.onnx", body, 0, 0, 0x0314, 0o120777 << 16, false, b"")).unwrap();
        assert!(crate::integrations::updater::extract_zip_entry_checked(&zp, "m.onnx", &outp, 1024, "", &cancel).is_err());

        // Trailing bytes after EOCD rejected
        let _ = std::fs::remove_file(&outp);
        std::fs::write(&zp, build_zip(b"m.onnx", body, 0, 0, 0x0314, 0o100644 << 16, false, b"JUNK")).unwrap();
        assert!(crate::integrations::updater::extract_zip_entry_checked(&zp, "m.onnx", &outp, 1024, "", &cancel).is_err());

        // Path traversal ("../m.onnx") rejected
        let _ = std::fs::remove_file(&outp);
        std::fs::write(&zp, build_zip(b"../m.onnx", body, 0, 0, 0x0314, 0o100644 << 16, false, b"")).unwrap();
        assert!(crate::integrations::updater::extract_zip_entry_checked(&zp, "m.onnx", &outp, 1024, "", &cancel).is_err());

        // Existing destination file rejected (create_new symlink/TOCTOU protection)
        std::fs::write(&outp, b"preexisting").unwrap();
        std::fs::write(&zp, build_zip(b"sub/m.onnx", body, 8, 0, 0x0314, 0o100644 << 16, false, b"")).unwrap();
        assert!(crate::integrations::updater::extract_zip_entry_checked(&zp, "m.onnx", &outp, 1024, "", &cancel).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_round2_undo_persona_engine_and_seedvc_pinning() {
        use crate::app::core::{ConfigUndoSnap, UndoHistory};
        use crate::config::{AppConfig, SEEDVC2_DOWNLOADS};

        // 1. All Seed-VC v2 download URLs must be pinned to an immutable commit SHA (never /resolve/main/)
        for item in SEEDVC2_DOWNLOADS {
            assert!(
                !item.url.contains("/resolve/main/"),
                "SEEDVC2 download {} must be commit-pinned: {}",
                item.filename,
                item.url
            );
            assert_eq!(item.sha256.len(), 64, "SHA-256 must be 64 hex chars");
        }

        // 2. ConfigUndoSnap captures & restores persona_engine across undo/redo, and drop_rvc_entries preserves MeanVC2/Seed-VC toggles
        let mut cfg = AppConfig::default();
        let mut hist = UndoHistory::default();
        let b1 = ConfigUndoSnap::capture(&cfg);
        cfg.meanvc_enable = true;
        cfg.persona_engine = 1;
        let a1 = ConfigUndoSnap::capture(&cfg);
        hist.push_snapshot(b1, a1);

        let b2 = ConfigUndoSnap::capture(&cfg);
        cfg.meanvc_enable = false;
        cfg.seedvc_enable = true;
        cfg.persona_engine = 2;
        let a2 = ConfigUndoSnap::capture(&cfg);
        hist.push_snapshot(b2, a2);

        // Switching an RVC voice must NOT wipe MeanVC2/Seed-VC undo history
        hist.drop_rvc_entries();
        assert_eq!(hist.len(), 2, "drop_rvc_entries must preserve non-RVC neural snapshots");

        assert!(hist.undo(&mut cfg).is_some());
        assert!(cfg.meanvc_enable && !cfg.seedvc_enable && cfg.persona_engine == 1);
        assert!(hist.redo(&mut cfg).is_some());
        assert!(!cfg.meanvc_enable && cfg.seedvc_enable && cfg.persona_engine == 2);
    }

    #[test]
    fn test_v601_audit_regressions_undo_sanitize_theme_and_neural_error_paths() {
        use crate::app::core::{ConfigUndoSnap, UndoHistory};
        use crate::charts::{
            render_hsv_sv_box_hidpi, EqCanvasState, PitchGraphState, VowelSpaceState,
        };
        use crate::config::{sanitize, AppConfig};
        use crate::domain::telemetry::{effective_output_f0, f0_to_norm};
        use crate::engine_ffi::{FullTelemetry, ScheduledParam};
        use crate::theme::{build_custom_palette, palette_high_contrast, palette_high_contrast_light};
        use serde_json::json;

        // 1. Undo/Redo after drop_rvc_entries must NEVER arm mutually exclusive neural engines simultaneously
        let mut cfg = AppConfig::default();
        let mut hist = UndoHistory::default();
        let b1 = ConfigUndoSnap::capture(&cfg);
        cfg.meanvc_enable = true;
        cfg.persona_engine = 1;
        let a1 = ConfigUndoSnap::capture(&cfg);
        hist.push_snapshot(b1, a1);

        let b2 = ConfigUndoSnap::capture(&cfg);
        cfg.meanvc_enable = false;
        cfg.rvc_enable = true;
        cfg.persona_engine = 0;
        let a2 = ConfigUndoSnap::capture(&cfg);
        hist.push_snapshot(b2, a2);

        // Dropping RVC-scoped entry leaves cfg.rvc_enable = true while undoing entry 1 restores meanvc_enable
        hist.drop_rvc_entries();
        assert!(hist.undo(&mut cfg).is_some());
        let armed = (cfg.seedvc_enable as u8)
            + (cfg.meanvc_enable as u8)
            + (cfg.rvc_enable as u8)
            + (cfg.pcnsf_enable as u8);
        assert!(armed <= 1, "undo must preserve neural exclusivity, got {armed} engines armed");

        // 2. config::sanitize quantizes seedvc_chunk_ms to valid dropdown steps and aligns persona_engine
        let sc = sanitize(Some(&json!({
            "seedvc_chunk_ms": 345,
            "seedvc_enable": true,
            "meanvc_enable": true,
            "persona_engine": 0
        })));
        assert_eq!(sc.seedvc_chunk_ms, 320);
        assert!(sc.seedvc_enable && !sc.meanvc_enable && !sc.rvc_enable && !sc.pcnsf_enable);
        assert_eq!(sc.persona_engine, 2);

        // 3. Bright custom accent (yellow) must use dark contrast-safe accent_text == on_accent
        let pal_y = build_custom_palette(0, "#facc15", "#38bdf8");
        assert_eq!(pal_y.accent_text, pal_y.on_accent);
        assert!(pal_y.accent_text.r < 40, "bright yellow accent must pick dark on-accent text");

        // 4. Unified F0 norm (65..380 Hz) & effective_output_f0 mute/gate guards
        assert!(f0_to_norm(380.0) >= 0.98);
        assert_eq!(f0_to_norm(40.0), 0.0);
        let tel_closed = FullTelemetry {
            f0_hz: 130.0,
            cur_st: 7.0,
            gate_gain: 0.05,
            ..Default::default()
        };
        assert_eq!(effective_output_f0(&AppConfig::default(), &tel_closed, false, false), 0.0);
        let tel_open = FullTelemetry {
            gate_gain: 1.0,
            ..tel_closed
        };
        assert_eq!(effective_output_f0(&AppConfig::default(), &tel_open, false, true), 0.0);
        assert!(effective_output_f0(&AppConfig::default(), &tel_open, false, false) > 180.0);

        // 5. Charts at tight mobile/min-desktop dimensions and HC-Light render cleanly
        let pg = PitchGraphState::default();
        let _ = pg.render_hidpi(520, 120, 2.0, &palette_high_contrast());
        let _ = render_hsv_sv_box_hidpi(404, 136, 2.0, 45.0, 1.0, 1.0);
        let eq = EqCanvasState::default();
        let _ = eq.render_hidpi(420, 160, 2.0, &palette_high_contrast_light());
        let vs = VowelSpaceState::default();
        let _ = vs.render_hidpi(260, 180, 2.0, &palette_high_contrast_light());

        // 6. C11 offline engine handles corrupt/missing PC-NSF, MeanVC2 & Seed-VC v2 models + scheduled neural_polish cleanly
        let tmp = std::env::temp_dir().join(format!("n3k0_v601_synth_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let bad_onnx = tmp.join("bad.onnx");
        let _ = std::fs::write(&bad_onnx, b"NOT_A_VALID_ONNX_PROTO");
        for fname in [
            "content_160ms.onnx",
            "dit_120ms.onnx",
            "vocoder.onnx",
            "speaker.onnx",
            "content.onnx",
            "campplus.onnx",
            "regulator.onnx",
            "estimator.onnx",
        ] {
            let _ = std::fs::write(tmp.join(fname), b"NOT_A_VALID_ONNX_PROTO");
        }
        let mut pcm = vec![0.0_f32; 4800];
        for (i, s) in pcm.iter_mut().enumerate() {
            *s = 0.15 * (2.0 * std::f32::consts::PI * 140.0 * i as f32 / 48000.0).sin();
        }
        let sched = [ScheduledParam {
            at_sec: 0.02,
            key: "neural_polish".into(),
            val: 1.0,
        }];
        let req_pc = crate::engine_ffi::OfflineProcessRequest {
            input_f32: pcm.clone(),
            params: vec![("pcnsf_enable".into(), 1.0), ("voice_mode".into(), 0.0)],
            pcnsf_model: bad_onnx.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(
            crate::engine_ffi::process_offline_f32_ex(&req_pc, &sched, true, None).is_ok(),
            "offline PC-NSF must fall back cleanly on corrupt ONNX"
        );
        let req_mvc = crate::engine_ffi::OfflineProcessRequest {
            input_f32: pcm.clone(),
            params: vec![("meanvc_enable".into(), 1.0)],
            meanvc_dir: tmp.to_string_lossy().into_owned(),
            meanvc_ref: bad_onnx.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(
            crate::engine_ffi::process_offline_f32_ex(&req_mvc, &[], true, None).is_ok(),
            "offline MeanVC2 must fall back cleanly on corrupt ONNX"
        );
        let req_svc = crate::engine_ffi::OfflineProcessRequest {
            input_f32: pcm,
            params: vec![("seedvc_enable".into(), 1.0)],
            seedvc_dir: tmp.to_string_lossy().into_owned(),
            seedvc_ref: bad_onnx.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(
            crate::engine_ffi::process_offline_f32_ex(&req_svc, &[], true, None).is_ok(),
            "offline Seed-VC v2 must fall back cleanly on corrupt ONNX"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_v610_audit_regressions_dsp_telemetry_theme_and_config() {
        use crate::config::{sanitize, AppConfig};
        use crate::domain::telemetry::effective_output_f0;
        use crate::engine_ffi::{process_offline_f32, FullTelemetry, OfflineProcessRequest};
        use crate::theme::{contrast_ratio, resolve_optical_palette};
        use serde_json::json;

        // 1. effective_output_f0 NaN / Inf telemetry guards
        let cfg = AppConfig::default();
        for bad_tel in [
            FullTelemetry { f0_hz: f64::NAN, gate_gain: 1.0, cur_st: 5.0, ..Default::default() },
            FullTelemetry { f0_hz: f64::INFINITY, gate_gain: 1.0, cur_st: 5.0, ..Default::default() },
            FullTelemetry { f0_hz: 140.0, gate_gain: f64::NAN, cur_st: 5.0, ..Default::default() },
            FullTelemetry { f0_hz: 140.0, gate_gain: 1.0, cur_st: f64::NAN, ..Default::default() },
            FullTelemetry { f0_hz: 140.0, gate_gain: 1.0, cur_st: f64::INFINITY, ..Default::default() },
        ] {
            let out = effective_output_f0(&cfg, &bad_tel, false, false);
            assert!(out.is_finite(), "effective_output_f0 must never return NaN/Inf, got {out}");
        }

        // 2. Extreme custom accents (#000000, #ffffff, #facc15) guarantee >= 4.5:1 chart contrast against p.well
        for surface in ["obsidian", "porcelain", "oled"] {
            for (fem, masc) in [
                ("#000000", "#ffffff"),
                ("#ffffff", "#000000"),
                ("#facc15", "#0a0a0a"),
                ("#fef08a", "#1e1b4b"),
            ] {
                for vmode in [0, 1] {
                    let p = resolve_optical_palette(surface, "custom", false, vmode, fem, masc);
                    let cr1 = contrast_ratio(p.accent_hi, p.well, p.bg_top);
                    let cr2 = contrast_ratio(p.accent2_hi, p.well, p.bg_top);
                    assert!(
                        cr1 >= 4.45,
                        "accent_hi contrast too low ({cr1:.2}:1) on {surface} vm={vmode} ({fem}/{masc})"
                    );
                    assert!(
                        cr2 >= 4.45,
                        "accent2_hi contrast too low ({cr2:.2}:1) on {surface} vm={vmode} ({fem}/{masc})"
                    );
                }
            }
        }

        // 3. Mobile Coach & Pitch Window config sanitization & persistence
        let s1 = sanitize(Some(&json!({
            "coach_goal": 2,
            "coach_auto_bypass": false,
            "pitch_window_s": 30
        })));
        assert_eq!(s1.coach_goal, Some(2));
        assert!(!s1.coach_auto_bypass);
        assert_eq!(s1.pitch_window_s, 30);

        let s2 = sanitize(Some(&json!({
            "coach_goal": 99,
            "pitch_window_s": 17
        })));
        assert_eq!(s2.coach_goal, None);
        assert_eq!(s2.pitch_window_s, 10);

        // 4. C11 Cepstral random-phase breathiness OLA loudness parity (Standard vs Low-Latency)
        let n = 24_000; // 0.5 s @ 48 kHz
        let mut sig = vec![0.0_f32; n];
        for (i, s) in sig.iter_mut().enumerate() {
            let t = i as f32 / 48_000.0;
            // Rich harmonic voice-like buzz (130 Hz + 260 Hz + 390 Hz + 650 Hz)
            *s = 0.14 * (2.0 * std::f32::consts::PI * 130.0 * t).sin()
                + 0.09 * (2.0 * std::f32::consts::PI * 260.0 * t).sin()
                + 0.06 * (2.0 * std::f32::consts::PI * 390.0 * t).sin()
                + 0.04 * (2.0 * std::f32::consts::PI * 650.0 * t).sin();
        }
        let rms = |xs: &[f32]| -> f64 {
            let tail = &xs[xs.len() / 3..];
            let s: f64 = tail.iter().map(|&v| (v as f64) * (v as f64)).sum();
            (s / tail.len().max(1) as f64).sqrt()
        };
        let cep_params = vec![
            ("pitch_mode".into(), 0.0), // Singing / Cepstral
            ("formant".into(), 1.18),
            ("breath".into(), 0.65),
            ("auto_level".into(), 0.0),
            ("gate".into(), -80.0),
            ("auto_gate".into(), 0.0),
        ];
        let (wet_std, _) = process_offline_f32(&OfflineProcessRequest {
            input_f32: sig.clone(),
            low_latency: false,
            params: cep_params.clone(),
            ..Default::default()
        })
        .expect("cepstral standard");
        let (wet_ll, _) = process_offline_f32(&OfflineProcessRequest {
            input_f32: sig,
            low_latency: true,
            params: cep_params,
            ..Default::default()
        })
        .expect("cepstral low-latency");
        assert!(wet_std.iter().all(|v| v.is_finite()));
        assert!(wet_ll.iter().all(|v| v.is_finite()));
        let r_std = rms(&wet_std).max(1e-6);
        let r_ll = rms(&wet_ll).max(1e-6);
        let diff_db = (20.0 * (r_std / r_ll).log10()).abs();
        assert!(
            diff_db < 1.5,
            "Cepstral Standard vs Low-Latency OLA loudness drift too high: {diff_db:.2} dB (std={r_std:.4}, ll={r_ll:.4})"
        );
    }
}
