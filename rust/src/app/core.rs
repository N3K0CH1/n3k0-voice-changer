//! Pure, Slint-free application core (`AppCore`): typed domain enums, complete Undo/Redo
//! history, parameter/preset/mode mutations, Coach/Calibration/Reconnect FSMs, and unit tests.
//!
//! Zero Slint or OS audio dependencies live in this module so every state transition can be
//! verified deterministically in milliseconds under `cargo test --lib`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::config::{
    preset_by_name, presets_for, AppConfig, CoachSession, VoiceMode, PRESET_KEYS,
};

use super::state::{DirtyFlags, COACH_BANDS};

// ============================================================================
// Typed Engine & Modal State Enums
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineState {
    #[default]
    Stopped,
    Starting,
    Live,
    Reconnecting,
    Stopping,
    Error,
}

impl EngineState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Live => "live",
            Self::Reconnecting => "reconnecting",
            Self::Stopping => "stopping",
            Self::Error => "error",
        }
    }

    pub const fn is_live(self) -> bool {
        matches!(self, Self::Live)
    }

    pub const fn is_active_anim(self) -> bool {
        matches!(self, Self::Live | Self::Starting | Self::Reconnecting)
    }

    pub const fn is_running_or_pending(self) -> bool {
        matches!(self, Self::Live | Self::Starting | Self::Reconnecting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveModal {
    #[default]
    None,
    MonitorPopover,
    Wizard,
    Calib,
    Diag,
    SavePreset,
    Share,
    Accent,
}

impl ActiveModal {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::MonitorPopover => "mon_pop",
            Self::Wizard => "wizard",
            Self::Calib => "calib",
            Self::Diag => "diag",
            Self::SavePreset => "save_preset",
            Self::Share => "share",
            Self::Accent => "accent",
        }
    }

    pub fn from_str_id(s: &str) -> Self {
        match s {
            "mon_pop" => Self::MonitorPopover,
            "wizard" => Self::Wizard,
            "calib" => Self::Calib,
            "diag" => Self::Diag,
            "save_preset" => Self::SavePreset,
            "share" => Self::Share,
            "accent" => Self::Accent,
            _ => Self::None,
        }
    }

    pub const fn is_open(self) -> bool {
        !matches!(self, Self::None)
    }
}

// ============================================================================
// Complete Undo / Redo History (DSP Params, Flags, Modes & Persona Controls)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct PersonaUndoSnap {
    pub rvc_pitch_st: f64,
    pub rvc_auto_pitch: bool,
    pub rvc_target_hz: f64,
    pub rvc_protect: f64,
    pub rvc_index_rate: f64,
    pub rvc_rms_mix: f64,
    pub rvc_morph: f64,
    pub meanvc_morph: f64,
    pub seedvc_cfg: f64,
}

impl PersonaUndoSnap {
    pub fn capture(cfg: &AppConfig) -> Self {
        Self {
            rvc_pitch_st: cfg.rvc_pitch_st,
            rvc_auto_pitch: cfg.rvc_auto_pitch,
            rvc_target_hz: cfg.rvc_target_hz,
            rvc_protect: cfg.rvc_protect,
            rvc_index_rate: cfg.rvc_index_rate,
            rvc_rms_mix: cfg.rvc_rms_mix,
            rvc_morph: cfg.rvc_morph,
            meanvc_morph: cfg.meanvc_morph,
            seedvc_cfg: cfg.seedvc_cfg,
        }
    }

    pub fn apply_to(&self, cfg: &mut AppConfig) {
        self.apply_with_peer(None, cfg);
    }

    pub fn apply_with_peer(&self, peer: Option<&Self>, cfg: &mut AppConfig) {
        if peer.is_none_or(|p| self.rvc_pitch_st != p.rvc_pitch_st) {
            cfg.rvc_pitch_st = self.rvc_pitch_st;
        }
        if peer.is_none_or(|p| self.rvc_auto_pitch != p.rvc_auto_pitch) {
            cfg.rvc_auto_pitch = self.rvc_auto_pitch;
        }
        if peer.is_none_or(|p| self.rvc_target_hz != p.rvc_target_hz) {
            cfg.rvc_target_hz = self.rvc_target_hz;
        }
        if peer.is_none_or(|p| self.rvc_protect != p.rvc_protect) {
            cfg.rvc_protect = self.rvc_protect;
        }
        if peer.is_none_or(|p| self.rvc_index_rate != p.rvc_index_rate) {
            cfg.rvc_index_rate = self.rvc_index_rate;
        }
        if peer.is_none_or(|p| self.rvc_rms_mix != p.rvc_rms_mix) {
            cfg.rvc_rms_mix = self.rvc_rms_mix;
        }
        if peer.is_none_or(|p| self.rvc_morph != p.rvc_morph) {
            cfg.rvc_morph = self.rvc_morph;
        }
        if peer.is_none_or(|p| self.meanvc_morph != p.meanvc_morph) {
            cfg.meanvc_morph = self.meanvc_morph;
        }
        if peer.is_none_or(|p| self.seedvc_cfg != p.seedvc_cfg) {
            cfg.seedvc_cfg = self.seedvc_cfg;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigUndoSnap {
    pub params: BTreeMap<String, f64>,
    pub preset: String,
    pub pitch_mode: i32,
    pub auto_formant: bool,
    pub auto_cep: bool,
    pub neural_polish: bool,
    pub pcnsf_enable: bool,
    pub auto_gate: bool,
    pub auto_level: bool,
    pub denoise: f64,
    pub gate: f64,
    pub denoise_mode: i32,
    pub rvc_enable: bool,
    pub meanvc_enable: bool,
    pub seedvc_enable: bool,
    pub persona_engine: i32,
    pub persona: PersonaUndoSnap,
}

impl ConfigUndoSnap {
    pub fn capture(cfg: &AppConfig) -> Self {
        Self {
            params: cfg.preset_param_snapshot(),
            preset: cfg.preset.clone(),
            pitch_mode: cfg.pitch_mode,
            auto_formant: cfg.auto_formant,
            auto_cep: cfg.auto_cep,
            neural_polish: cfg.neural_polish,
            pcnsf_enable: cfg.pcnsf_enable,
            auto_gate: cfg.auto_gate,
            auto_level: cfg.auto_level,
            denoise: cfg.denoise,
            gate: cfg.gate,
            denoise_mode: cfg.denoise_mode,
            rvc_enable: cfg.rvc_enable,
            meanvc_enable: cfg.meanvc_enable,
            seedvc_enable: cfg.seedvc_enable,
            persona_engine: cfg.persona_engine,
            persona: PersonaUndoSnap::capture(cfg),
        }
    }

    pub fn apply_to(&self, cfg: &mut AppConfig) {
        self.apply_with_peer(None, cfg);
    }

    pub fn apply_with_peer(&self, peer: Option<&Self>, cfg: &mut AppConfig) {
        if peer.is_none_or(|p| self.preset != p.preset) {
            cfg.preset = self.preset.clone();
        }
        for (k, v) in &self.params {
            if peer.is_none_or(|p| p.params.get(k) != Some(v)) {
                cfg.set_param(k, *v);
            }
        }
        if peer.is_none_or(|p| self.pitch_mode != p.pitch_mode) {
            cfg.pitch_mode = self.pitch_mode;
        }
        if peer.is_none_or(|p| self.auto_formant != p.auto_formant) {
            cfg.auto_formant = self.auto_formant;
        }
        if peer.is_none_or(|p| self.auto_cep != p.auto_cep) {
            cfg.auto_cep = self.auto_cep;
        }
        if peer.is_none_or(|p| self.neural_polish != p.neural_polish) {
            cfg.neural_polish = self.neural_polish;
        }
        if peer.is_none_or(|p| self.pcnsf_enable != p.pcnsf_enable) {
            cfg.pcnsf_enable = self.pcnsf_enable;
        }
        if peer.is_none_or(|p| self.auto_gate != p.auto_gate) {
            cfg.auto_gate = self.auto_gate;
        }
        if peer.is_none_or(|p| self.auto_level != p.auto_level) {
            cfg.auto_level = self.auto_level;
        }
        if peer.is_none_or(|p| self.denoise != p.denoise) {
            cfg.set_param("denoise", self.denoise);
        }
        if peer.is_none_or(|p| self.gate != p.gate) {
            cfg.set_param("gate", self.gate);
        }
        if peer.is_none_or(|p| self.denoise_mode != p.denoise_mode) {
            cfg.denoise_mode = self.denoise_mode;
        }
        if peer.is_none_or(|p| self.rvc_enable != p.rvc_enable) {
            cfg.rvc_enable = self.rvc_enable;
        }
        if peer.is_none_or(|p| self.meanvc_enable != p.meanvc_enable) {
            cfg.meanvc_enable = self.meanvc_enable;
        }
        if peer.is_none_or(|p| self.seedvc_enable != p.seedvc_enable) {
            cfg.seedvc_enable = self.seedvc_enable;
        }
        if peer.is_none_or(|p| self.persona_engine != p.persona_engine) {
            cfg.persona_engine = self.persona_engine;
        }
        self.persona.apply_with_peer(peer.map(|p| &p.persona), cfg);
        // Never allow undo/redo after drop_rvc_entries() to arm mutually exclusive neural engines
        cfg.enforce_neural_exclusivity();
    }
}

#[derive(Debug, Clone)]
pub enum UndoEntry {
    Param {
        key: String,
        before: f64,
        after: f64,
        at: Instant,
    },
    RvcParam {
        key: String,
        before: f64,
        after: f64,
        at: Instant,
    },
    Snapshot {
        before: Box<ConfigUndoSnap>,
        after: Box<ConfigUndoSnap>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum UndoApplied {
    SingleParam {
        key: String,
        engine_val: f64,
    },
    RvcParam {
        key: String,
        engine_key: &'static str,
        engine_val: f64,
    },
    FullSnapshot {
        persona_changed: bool,
        rvc_enable_changed: bool,
    },
}

#[derive(Debug, Clone, Default)]
pub struct UndoHistory {
    entries: Vec<UndoEntry>,
    pos: usize,
}

impl UndoHistory {
    pub const MAX_ENTRIES: usize = 80;
    pub const COALESCE_WINDOW: Duration = Duration::from_millis(650);

    pub fn push(&mut self, entry: UndoEntry) {
        self.entries.truncate(self.pos);
        let coalesced_noop = match (&entry, self.entries.last_mut()) {
            (
                UndoEntry::Param {
                    key, after, at, ..
                },
                Some(UndoEntry::Param {
                    key: prev_k,
                    before: prev_b,
                    after: prev_a,
                    at: prev_t,
                }),
            )
            | (
                UndoEntry::RvcParam {
                    key, after, at, ..
                },
                Some(UndoEntry::RvcParam {
                    key: prev_k,
                    before: prev_b,
                    after: prev_a,
                    at: prev_t,
                }),
            ) if prev_k == key && at.duration_since(*prev_t) < Self::COALESCE_WINDOW => {
                *prev_a = *after;
                *prev_t = *at;
                Some((*prev_b - *after).abs() < 1e-6)
            }
            _ => None,
        };
        if let Some(is_noop) = coalesced_noop {
            if is_noop {
                self.entries.pop();
                self.pos = self.entries.len();
            }
            return;
        }
        self.entries.push(entry);
        if self.entries.len() > Self::MAX_ENTRIES {
            let d = self.entries.len() - Self::MAX_ENTRIES;
            self.entries.drain(0..d);
        }
        self.pos = self.entries.len();
    }

    pub fn push_snapshot(&mut self, before: ConfigUndoSnap, after: ConfigUndoSnap) {
        if before == after {
            return;
        }
        self.push(UndoEntry::Snapshot {
            before: Box::new(before),
            after: Box::new(after),
        });
    }

    pub fn can_undo(&self) -> bool {
        self.pos > 0
    }

    pub fn can_redo(&self) -> bool {
        self.pos < self.entries.len()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.pos = 0;
    }

    /// Drops RVC-voice-specific undo entries when switching active RVC voice so Ctrl+Z
    /// can never overwrite Voice B's saved profile with Voice A's slider values.
    pub fn drop_rvc_entries(&mut self) {
        let mut new_entries = Vec::with_capacity(self.entries.len());
        let mut new_pos = 0usize;
        for (i, e) in self.entries.drain(..).enumerate() {
            let is_rvc_scoped = match &e {
                UndoEntry::RvcParam { key, .. } => {
                    !matches!(key.as_str(), "meanvc_morph" | "seedvc_cfg")
                }
                UndoEntry::Snapshot { before, after } => {
                    let rvc_sliders_changed = before.persona.rvc_pitch_st != after.persona.rvc_pitch_st
                        || before.persona.rvc_auto_pitch != after.persona.rvc_auto_pitch
                        || before.persona.rvc_target_hz != after.persona.rvc_target_hz
                        || before.persona.rvc_protect != after.persona.rvc_protect
                        || before.persona.rvc_index_rate != after.persona.rvc_index_rate
                        || before.persona.rvc_rms_mix != after.persona.rvc_rms_mix
                        || before.persona.rvc_morph != after.persona.rvc_morph;
                    rvc_sliders_changed || before.rvc_enable != after.rvc_enable
                }
                UndoEntry::Param { .. } => false,
            };
            if !is_rvc_scoped {
                new_entries.push(e);
                if i < self.pos {
                    new_pos += 1;
                }
            }
        }
        self.entries = new_entries;
        self.pos = new_pos;
    }

    pub fn undo(&mut self, cfg: &mut AppConfig) -> Option<UndoApplied> {
        if self.pos == 0 {
            return None;
        }
        self.pos -= 1;
        match self.entries[self.pos].clone() {
            UndoEntry::Param { key, before, .. } => {
                cfg.set_param(&key, before);
                let engine_val = if key == "target_hz" {
                    cfg.effective_engine_target_hz()
                } else {
                    before
                };
                Some(UndoApplied::SingleParam { key, engine_val })
            }
            UndoEntry::RvcParam { key, before, .. } => {
                let (_, engine_key, engine_val) = apply_rvc_param_to_cfg(cfg, &key, before)?;
                Some(UndoApplied::RvcParam {
                    key,
                    engine_key,
                    engine_val,
                })
            }
            UndoEntry::Snapshot { before, after } => {
                let persona_changed = before.persona != after.persona;
                let rvc_enable_changed = before.rvc_enable != after.rvc_enable
                    || before.meanvc_enable != after.meanvc_enable
                    || before.seedvc_enable != after.seedvc_enable
                    || before.pcnsf_enable != after.pcnsf_enable;
                before.apply_with_peer(Some(&after), cfg);
                Some(UndoApplied::FullSnapshot {
                    persona_changed,
                    rvc_enable_changed,
                })
            }
        }
    }

    pub fn redo(&mut self, cfg: &mut AppConfig) -> Option<UndoApplied> {
        if self.pos >= self.entries.len() {
            return None;
        }
        let entry = self.entries[self.pos].clone();
        self.pos += 1;
        match entry {
            UndoEntry::Param { key, after, .. } => {
                cfg.set_param(&key, after);
                let engine_val = if key == "target_hz" {
                    cfg.effective_engine_target_hz()
                } else {
                    after
                };
                Some(UndoApplied::SingleParam { key, engine_val })
            }
            UndoEntry::RvcParam { key, after, .. } => {
                let (_, engine_key, engine_val) = apply_rvc_param_to_cfg(cfg, &key, after)?;
                Some(UndoApplied::RvcParam {
                    key,
                    engine_key,
                    engine_val,
                })
            }
            UndoEntry::Snapshot { before, after } => {
                let persona_changed = before.persona != after.persona;
                let rvc_enable_changed = before.rvc_enable != after.rvc_enable
                    || before.meanvc_enable != after.meanvc_enable
                    || before.seedvc_enable != after.seedvc_enable
                    || before.pcnsf_enable != after.pcnsf_enable;
                after.apply_with_peer(Some(&before), cfg);
                Some(UndoApplied::FullSnapshot {
                    persona_changed,
                    rvc_enable_changed,
                })
            }
        }
    }
}

/// Applies a Persona/RVC continuous slider value to `AppConfig`, returning
/// `(previous_val, engine_param_key, engine_param_val)`.
pub fn apply_rvc_param_to_cfg(
    cfg: &mut AppConfig,
    key: &str,
    raw_val: f64,
) -> Option<(f64, &'static str, f64)> {
    let meta = crate::config::RVC_PARAMS.iter().find(|p| p.key == key)?;
    let prev = cfg.get_param(meta.key);
    if !cfg.set_param(meta.key, raw_val) {
        return None;
    }
    let (engine_key, engine_val) = if meta.key == "rvc_target_hz" {
        ("target_hz", cfg.effective_engine_target_hz())
    } else {
        (meta.key, cfg.get_param(meta.key))
    };
    Some((prev, engine_key, engine_val))
}

/// Applies a Persona/RVC slider mutation with 650 ms coalesced undo tracking and granular dirty flags.
pub fn apply_rvc_param_change(
    cfg: &mut AppConfig,
    undo: &mut UndoHistory,
    key: &str,
    raw_val: f64,
    now: Instant,
) -> Option<(&'static str, f64, u64)> {
    let (prev, engine_key, engine_val) = apply_rvc_param_to_cfg(cfg, key, raw_val)?;
    let next = cfg.get_param(key);
    if (next - prev).abs() < 1e-6 {
        return None;
    }
    undo.push(UndoEntry::RvcParam {
        key: key.to_string(),
        before: prev,
        after: next,
        at: now,
    });
    let mut dirty_bits = DirtyFlags::PARAMS_RVC;
    if key == "rvc_target_hz" {
        dirty_bits |= DirtyFlags::CHART_PITCH;
    }
    Some((engine_key, engine_val, dirty_bits))
}

// ============================================================================
// Pure Parameter, Preset & Voice-Mode State Transitions
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct ParamChangeEffect {
    pub engine_key: &'static str,
    pub engine_val: f64,
    pub dirty_bits: u64,
    pub sync_eq: bool,
    pub sync_chain: bool,
    pub cleared_custom_preset: bool,
}

/// Applies a DSP slider/text parameter change to `AppConfig` and records undo if requested.
/// Always resolves `"target_hz"` through `AppConfig::effective_engine_target_hz()`.
pub fn apply_param_change(
    cfg: &mut AppConfig,
    undo: &mut UndoHistory,
    key: &str,
    raw_val: f64,
    record_undo: bool,
    now: Instant,
) -> Option<ParamChangeEffect> {
    let meta = crate::config::param_meta(key)?;
    let prev = cfg.get_param(meta.key);
    if !cfg.set_param(meta.key, raw_val) {
        return None;
    }
    let next = cfg.get_param(meta.key);
    if (next - prev).abs() < 1e-6 {
        return None;
    }
    if record_undo {
        undo.push(UndoEntry::Param {
            key: meta.key.to_string(),
            before: prev,
            after: next,
            at: now,
        });
    }
    let (engine_key, engine_val) = if meta.key == "target_hz" {
        ("target_hz", cfg.effective_engine_target_hz())
    } else {
        (meta.key, next)
    };

    let mut dirty_bits = DirtyFlags::param_section_for(key);
    if key == "gate" {
        dirty_bits |= DirtyFlags::CHART_DOCK;
    }
    if key == "target_hz" {
        dirty_bits |= DirtyFlags::CHART_PITCH;
    }
    if matches!(key, "formant" | "pitch_st") {
        dirty_bits |= DirtyFlags::PROFILE;
    }

    Some(ParamChangeEffect {
        engine_key,
        engine_val,
        dirty_bits,
        sync_eq: matches!(key, "body" | "eq_pres" | "eq_sib" | "eq_air"),
        sync_chain: key == "denoise",
        cleared_custom_preset: PRESET_KEYS.contains(&key),
    })
}

/// Applies a built-in preset for the active voice mode with full undo snapshot.
pub fn apply_builtin_preset(cfg: &mut AppConfig, undo: &mut UndoHistory, name: &str) {
    let before = ConfigUndoSnap::capture(cfg);
    let p = preset_by_name(cfg.voice_mode, name);
    cfg.apply_preset_def(p);
    let after = ConfigUndoSnap::capture(cfg);
    undo.push_snapshot(before, after);
}

/// Applies a saved custom preset by case-insensitive name for the active voice mode.
/// Returns the canonical stored preset name on match.
pub fn apply_custom_preset_by_name(
    cfg: &mut AppConfig,
    undo: &mut UndoHistory,
    name: &str,
) -> Option<String> {
    let nl = name.to_ascii_lowercase();
    let mkey = cfg.voice_mode.to_string();
    let (canonical, vals) = cfg.custom_presets.get(&mkey).and_then(|m| {
        m.iter()
            .find(|(k, _)| k.to_ascii_lowercase() == nl)
            .map(|(k, v)| (k.clone(), v.clone()))
    })?;
    let before = ConfigUndoSnap::capture(cfg);
    for (pk, pv) in vals {
        cfg.set_param(&pk, pv);
    }
    let after = ConfigUndoSnap::capture(cfg);
    undo.push_snapshot(before, after);
    Some(canonical)
}

/// Resolves a preset name (built-in first, then custom) for control commands / OSC.
pub enum PresetLookup {
    BuiltIn(&'static str),
    Custom(String),
}

pub fn lookup_preset_name(cfg: &AppConfig, name: &str) -> Option<PresetLookup> {
    let pl = name.to_ascii_lowercase();
    if let Some(def) = presets_for(cfg.voice_mode)
        .iter()
        .find(|p| p.name.to_ascii_lowercase() == pl)
    {
        return Some(PresetLookup::BuiltIn(def.name));
    }
    let mkey = cfg.voice_mode.to_string();
    cfg.custom_presets.get(&mkey).and_then(|m| {
        m.keys()
            .find(|k| k.to_ascii_lowercase() == pl)
            .map(|k| PresetLookup::Custom(k.clone()))
    })
}

/// Switches between Feminine and Masculine modes using typed `ModeProfile` persistence,
/// resetting undo history and updating the Coach goal when idle.
/// Returns `true` if the mode actually changed.
pub fn switch_voice_mode_core(
    cfg: &mut AppConfig,
    undo: &mut UndoHistory,
    coach: &mut CoachState,
    target: VoiceMode,
) -> bool {
    let current = cfg.voice_mode_enum();
    if target == current {
        return false;
    }
    cfg.save_mode_profile(current);
    cfg.voice_mode = target.as_i32();
    if let Some(saved) = cfg.load_mode_profile(target) {
        saved.apply_to(cfg);
    } else {
        let def = preset_by_name(target.as_i32(), &cfg.preset);
        cfg.apply_preset_def(def);
    }
    if !coach.active {
        coach.goal_idx = if target == VoiceMode::Masculine { 2 } else { 0 };
        cfg.coach_goal = Some(coach.goal_idx as i32);
    }
    undo.clear();
    true
}

// ============================================================================
// Coach, Calibration & Hotplug Auto-Reconnect Pure FSMs
// ============================================================================

pub struct CoachState {
    pub active: bool,
    pub forced_bypass: bool,
    pub goal_idx: usize,
    pub passage_idx: usize,
    pub auto_bypass: bool,
    pub t0: Instant,
    pub voiced_ticks: u32,
    pub in_zone_ticks: u32,
    pub f0_sum: f64,
    pub vtl_sum: f64,
    pub vtl_n: u32,
}

impl Default for CoachState {
    fn default() -> Self {
        Self {
            active: false,
            forced_bypass: false,
            goal_idx: 0,
            passage_idx: 0,
            auto_bypass: true,
            t0: Instant::now(),
            voiced_ticks: 0,
            in_zone_ticks: 0,
            f0_sum: 0.0,
            vtl_sum: 0.0,
            vtl_n: 0,
        }
    }
}

impl CoachState {
    pub fn band(&self) -> (f64, f64, &'static str) {
        COACH_BANDS[self.goal_idx.min(COACH_BANDS.len() - 1)]
    }

    pub fn start(&mut self, now: Instant) {
        self.active = true;
        self.t0 = now;
        self.voiced_ticks = 0;
        self.in_zone_ticks = 0;
        self.f0_sum = 0.0;
        self.vtl_sum = 0.0;
        self.vtl_n = 0;
    }

    pub fn record_sample(&mut self, f0_hz: f64, vtl_hz: f64) {
        if !self.active || f0_hz <= 45.0 {
            return;
        }
        let (lo, hi, _) = self.band();
        self.voiced_ticks = self.voiced_ticks.saturating_add(1);
        self.f0_sum += f0_hz;
        if f0_hz >= lo && f0_hz <= hi {
            self.in_zone_ticks = self.in_zone_ticks.saturating_add(1);
        }
        if vtl_hz > 0.0 {
            self.vtl_sum += vtl_hz;
            self.vtl_n = self.vtl_n.saturating_add(1);
        }
    }

    pub fn in_zone_pct(&self) -> Option<f64> {
        if self.voiced_ticks > 0 {
            Some(100.0 * (self.in_zone_ticks as f64) / (self.voiced_ticks as f64))
        } else {
            None
        }
    }

    pub fn avg_pitch_hz(&self) -> Option<f64> {
        if self.voiced_ticks > 0 {
            Some(self.f0_sum / (self.voiced_ticks as f64))
        } else {
            None
        }
    }

    pub fn avg_vtl_hz(&self) -> Option<f64> {
        if self.vtl_n > 0 {
            Some(self.vtl_sum / (self.vtl_n as f64))
        } else {
            None
        }
    }

    /// Finishes the active coaching session and returns a persistent `CoachSession`
    /// if enough voiced frames (>= 5) were observed.
    pub fn finish(&mut self, now: Instant, timestamp: String) -> Option<CoachSession> {
        if !self.active {
            return None;
        }
        self.active = false;
        let dur_s = now.duration_since(self.t0).as_secs() as u32;
        if self.voiced_ticks < 5 {
            return None;
        }
        let pct = self.in_zone_pct().unwrap_or(0.0);
        let avg_f0 = self.avg_pitch_hz().unwrap_or(0.0);
        let avg_vtl = self.avg_vtl_hz().unwrap_or(0.0);
        let (_, _, goal_label) = self.band();
        Some(CoachSession {
            date: timestamp,
            goal: goal_label.to_string(),
            in_zone_pct: (pct * 10.0).round() / 10.0,
            avg_f0: (avg_f0 * 10.0).round() / 10.0,
            avg_vtl: avg_vtl.round(),
            seconds: dur_s,
        })
    }
}

pub struct CalibState {
    pub active: bool,
    pub phase: u8,
    pub quiet_started: Instant,
    pub opened_at: Instant,
    pub awaiting_relearn_epoch: i32,
    pub relearn_seen: bool,
    pub noise_db: f64,
    pub f0: f64,
    pub vtl: f64,
    pub h12: f64,
    pub conf: f64,
    pub prev_f0: f64,
    pub prev_timbre: f64,
    pub prev_h12: Option<f64>,
    pub prev_conf: f64,
}

impl Default for CalibState {
    fn default() -> Self {
        Self {
            active: false,
            phase: 0,
            quiet_started: Instant::now(),
            opened_at: Instant::now(),
            awaiting_relearn_epoch: 0,
            relearn_seen: false,
            noise_db: -70.0,
            f0: 0.0,
            vtl: 0.0,
            h12: 0.0,
            conf: 0.0,
            prev_f0: 0.0,
            prev_timbre: 0.0,
            prev_h12: None,
            prev_conf: 0.0,
        }
    }
}

impl CalibState {
    pub fn begin(cfg: &AppConfig, awaiting_relearn_epoch: i32, now: Instant) -> Self {
        Self::begin_with_opts(cfg, None, awaiting_relearn_epoch, -70.0, false, now)
    }

    pub fn begin_with_opts(
        cfg: &AppConfig,
        prev_active: Option<&CalibState>,
        awaiting_relearn_epoch: i32,
        noise_db: f64,
        relearn_seen: bool,
        now: Instant,
    ) -> Self {
        let (prev_f0, prev_timbre, prev_h12, prev_conf) = match prev_active {
            Some(prev) if prev.active => (prev.prev_f0, prev.prev_timbre, prev.prev_h12, prev.prev_conf),
            _ => (cfg.f0_est, cfg.timbre_est, cfg.h12_est, cfg.profile_conf),
        };
        Self {
            active: true,
            phase: 0,
            quiet_started: now,
            opened_at: now,
            awaiting_relearn_epoch,
            relearn_seen,
            noise_db,
            f0: 0.0,
            vtl: 0.0,
            h12: 0.0,
            conf: 0.0,
            prev_f0,
            prev_timbre,
            prev_h12,
            prev_conf,
        }
    }

    pub fn restore_previous_profile(&self, cfg: &mut AppConfig) {
        cfg.f0_est = self.prev_f0;
        cfg.timbre_est = self.prev_timbre;
        cfg.h12_est = self.prev_h12;
        cfg.profile_conf = self.prev_conf;
    }

    pub fn commit_measured_profile(&self, cfg: &mut AppConfig) {
        if self.f0 > 50.0 {
            cfg.f0_est = self.f0;
        }
        if self.vtl > 400.0 {
            cfg.timbre_est = self.vtl;
        }
        if self.h12.is_finite() && self.h12.abs() < 40.0 && self.h12 != 0.0 {
            cfg.h12_est = Some(self.h12);
        }
        if self.conf > 0.0 {
            cfg.profile_conf = self.conf.clamp(0.0, 1.0);
        }
    }
}

#[derive(Debug, Default)]
pub struct ReconnectState {
    pub active: bool,
    pub attempt: u8,
    pub next_at: Option<Instant>,
    pub toast_id: Option<i32>,
    pub pending_fallback_mic: Option<(String, String)>,
}

impl ReconnectState {
    pub const MAX_ATTEMPTS: u8 = 3;
    pub const BACKOFF: Duration = Duration::from_secs(2);

    pub fn begin(&mut self, now: Instant) {
        self.active = true;
        self.attempt = 1;
        self.next_at = Some(now + Self::BACKOFF);
        self.toast_id = None;
        self.pending_fallback_mic = None;
    }

    /// Schedules the next retry if under `MAX_ATTEMPTS`. Returns `Some(attempt)` or `None` if exhausted.
    pub fn schedule_next_attempt(&mut self, now: Instant) -> Option<u8> {
        if !self.active || self.attempt >= Self::MAX_ATTEMPTS {
            return None;
        }
        self.attempt += 1;
        self.next_at = Some(now + Self::BACKOFF);
        Some(self.attempt)
    }

    pub fn is_retry_due(&self, now: Instant) -> bool {
        self.active && self.next_at.is_some_and(|t| now >= t)
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.attempt = 0;
        self.next_at = None;
        self.pending_fallback_mic = None;
    }
}

// ============================================================================
// Pure Unit Tests (Zero Slint Window Required!)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DENOISE_BARK, DENOISE_GTCRN, PITCH_AUTO, PITCH_FIXED};

    #[test]
    fn undo_history_coalesces_slider_drags_and_restores_full_snapshots() {
        let mut cfg = AppConfig::default();
        let mut undo = UndoHistory::default();
        let t0 = Instant::now();

        // Rapid slider drags within 650 ms coalesce into 1 undo step
        let e1 = apply_param_change(&mut cfg, &mut undo, "formant", 1.22, true, t0).unwrap();
        assert!(e1.cleared_custom_preset);
        assert_eq!(e1.engine_key, "formant");
        let _ = apply_param_change(
            &mut cfg,
            &mut undo,
            "formant",
            1.26,
            true,
            t0 + Duration::from_millis(120),
        )
        .unwrap();
        assert_eq!(undo.len(), 1);
        assert!((cfg.formant - 1.26).abs() < 1e-6);

        // Toggle DSP + Persona flags as a full snapshot
        let before = ConfigUndoSnap::capture(&cfg);
        cfg.pitch_mode = PITCH_FIXED;
        cfg.auto_formant = false;
        cfg.neural_polish = true;
        cfg.denoise_mode = DENOISE_GTCRN;
        cfg.rvc_pitch_st = 5.5;
        cfg.rvc_protect = 0.22;
        let after = ConfigUndoSnap::capture(&cfg);
        undo.push_snapshot(before, after);
        assert_eq!(undo.len(), 2);

        // Undo snapshot restores ALL DSP + Persona flags cleanly
        assert_eq!(
            undo.undo(&mut cfg),
            Some(UndoApplied::FullSnapshot {
                persona_changed: true,
                rvc_enable_changed: false,
            })
        );
        assert_eq!(cfg.pitch_mode, PITCH_AUTO);
        assert!(cfg.auto_formant);
        assert!(!cfg.neural_polish);
        assert_eq!(cfg.denoise_mode, DENOISE_BARK);
        assert!((cfg.rvc_pitch_st - 0.0).abs() < 1e-6);
        assert!((cfg.rvc_protect - 0.33).abs() < 1e-6);

        // Undo coalesced formant drag returns straight to default 1.19
        assert!(matches!(
            undo.undo(&mut cfg),
            Some(UndoApplied::SingleParam { ref key, .. }) if key == "formant"
        ));
        assert!((cfg.formant - 1.19).abs() < 1e-6);
        assert!(!undo.can_undo());
        assert!(undo.can_redo());

        // Redo replays both cleanly
        assert!(undo.redo(&mut cfg).is_some());
        assert!((cfg.formant - 1.26).abs() < 1e-6);
        assert_eq!(
            undo.redo(&mut cfg),
            Some(UndoApplied::FullSnapshot {
                persona_changed: true,
                rvc_enable_changed: false,
            })
        );
        assert_eq!(cfg.pitch_mode, PITCH_FIXED);
        assert!(cfg.neural_polish);
        assert!((cfg.rvc_pitch_st - 5.5).abs() < 1e-6);
    }

    #[test]
    fn target_hz_uses_unified_effective_engine_target_hz() {
        let mut cfg = AppConfig::default();
        let mut undo = UndoHistory::default();
        cfg.rvc_enable = true;
        cfg.rvc_auto_pitch = true;
        cfg.rvc_target_hz = 212.0;

        let eff = apply_param_change(&mut cfg, &mut undo, "target_hz", 195.0, true, Instant::now())
            .expect("target_hz changed");
        assert_eq!(eff.engine_key, "target_hz");
        // Even though DSP target_hz changed to 195 Hz, active Persona auto-pitch keeps engine at 212 Hz!
        assert!((eff.engine_val - 212.0).abs() < 1e-6);

        // Disabling Persona restores DSP target_hz
        cfg.rvc_enable = false;
        assert!((cfg.effective_engine_target_hz() - 195.0).abs() < 1e-6);
    }

    #[test]
    fn voice_mode_switch_preserves_typed_mode_profiles_and_clears_undo() {
        let mut cfg = AppConfig::default();
        let mut undo = UndoHistory::default();
        let mut coach = CoachState::default();

        apply_param_change(&mut cfg, &mut undo, "formant", 1.25, true, Instant::now());
        cfg.pitch_mode = PITCH_FIXED;
        cfg.auto_formant = false;
        assert!(undo.can_undo());

        assert!(switch_voice_mode_core(
            &mut cfg,
            &mut undo,
            &mut coach,
            VoiceMode::Masculine
        ));
        assert_eq!(cfg.voice_mode_enum(), VoiceMode::Masculine);
        assert_eq!(coach.goal_idx, 2);
        assert_eq!(cfg.coach_goal, Some(2));
        assert!(!undo.can_undo(), "switching voice mode must clear undo history");
        assert!(cfg.formant < 1.0, "masculine default formant should be < 1.0");

        // Customize Masculine and switch back to Feminine
        cfg.set_param("formant", 0.84);
        assert!(switch_voice_mode_core(
            &mut cfg,
            &mut undo,
            &mut coach,
            VoiceMode::Feminine
        ));
        assert!((cfg.formant - 1.25).abs() < 1e-6);
        assert_eq!(cfg.pitch_mode, PITCH_FIXED);
        assert!(!cfg.auto_formant);
        assert_eq!(coach.goal_idx, 0);
        assert_eq!(cfg.coach_goal, Some(0));

        // Switch back to Masculine and confirm 0.84 was persisted via ModeProfile
        assert!(switch_voice_mode_core(
            &mut cfg,
            &mut undo,
            &mut coach,
            VoiceMode::Masculine
        ));
        assert!((cfg.formant - 0.84).abs() < 1e-6);
    }

    #[test]
    fn preset_lookup_and_custom_preset_application() {
        let mut cfg = AppConfig::default();
        let mut undo = UndoHistory::default();

        apply_builtin_preset(&mut cfg, &mut undo, "Strong");
        assert_eq!(cfg.preset, "Strong");
        assert!(!cfg.is_preset_modified());
        assert!(undo.can_undo());

        apply_param_change(&mut cfg, &mut undo, "formant", 1.31, true, Instant::now());
        assert!(cfg.is_preset_modified());

        let mut custom_vals = BTreeMap::new();
        custom_vals.insert("formant".to_string(), 1.14);
        custom_vals.insert("target_hz".to_string(), 178.0);
        cfg.custom_presets
            .entry("0".to_string())
            .or_default()
            .insert("Warm Alto".to_string(), custom_vals);

        assert!(matches!(
            lookup_preset_name(&cfg, "light"),
            Some(PresetLookup::BuiltIn("Light"))
        ));
        assert!(matches!(
            lookup_preset_name(&cfg, "warm alto"),
            Some(PresetLookup::Custom(ref n)) if n == "Warm Alto"
        ));

        let applied = apply_custom_preset_by_name(&mut cfg, &mut undo, "WARM ALTO");
        assert_eq!(applied.as_deref(), Some("Warm Alto"));
        assert!((cfg.formant - 1.14).abs() < 1e-6);
        assert!((cfg.target_hz - 178.0).abs() < 1e-6);
    }

    #[test]
    fn coach_calibration_and_reconnect_fsms_behave_deterministically() {
        let t0 = Instant::now();

        // Coach FSM
        let mut coach = CoachState::default();
        coach.start(t0);
        for _ in 0..8 {
            coach.record_sample(205.0, 1280.0); // inside feminine band 175..235
        }
        for _ in 0..2 {
            coach.record_sample(140.0, 1180.0); // outside feminine band
        }
        let session = coach
            .finish(t0 + Duration::from_secs(12), "2026-12-25 04:00".into())
            .expect("session with 10 voiced samples should save");
        assert!((session.in_zone_pct - 80.0).abs() < 0.2);
        assert!((session.avg_f0 - 192.0).abs() < 0.2);
        assert!((session.avg_vtl - 1260.0).abs() < 1.0);
        assert_eq!(session.seconds, 12);
        assert!(!coach.active);

        // Calibration FSM cancel restores previous profile cleanly
        let mut cfg = AppConfig {
            f0_est: 128.0,
            timbre_est: 1190.0,
            h12_est: Some(3.2),
            profile_conf: 0.85,
            ..Default::default()
        };
        let mut cal = CalibState::begin(&cfg, 4, t0);
        cal.f0 = 150.0;
        cal.vtl = 1300.0;
        cal.h12 = 6.0;
        cal.conf = 0.92;
        cal.commit_measured_profile(&mut cfg);
        assert_eq!(cfg.f0_est, 150.0);
        assert_eq!(cfg.h12_est, Some(6.0));
        cal.restore_previous_profile(&mut cfg);
        assert_eq!(cfg.f0_est, 128.0);
        assert_eq!(cfg.h12_est, Some(3.2));

        // Reconnect FSM schedules attempts 1 -> 2 -> 3 -> exhausted
        let mut rc = ReconnectState::default();
        rc.begin(t0);
        assert_eq!(rc.attempt, 1);
        assert!(!rc.is_retry_due(t0 + Duration::from_secs(1)));
        assert!(rc.is_retry_due(t0 + Duration::from_secs(2)));
        assert_eq!(rc.schedule_next_attempt(t0 + Duration::from_secs(2)), Some(2));
        assert_eq!(rc.schedule_next_attempt(t0 + Duration::from_secs(4)), Some(3));
        assert_eq!(rc.schedule_next_attempt(t0 + Duration::from_secs(6)), None);
        rc.clear();
        assert!(!rc.active);
    }

    #[test]
    fn active_modal_and_engine_state_roundtrip() {
        for m in [
            ActiveModal::None,
            ActiveModal::MonitorPopover,
            ActiveModal::Wizard,
            ActiveModal::Calib,
            ActiveModal::Diag,
            ActiveModal::SavePreset,
            ActiveModal::Share,
            ActiveModal::Accent,
        ] {
            assert_eq!(ActiveModal::from_str_id(m.as_str()), m);
            assert_eq!(m.is_open(), m != ActiveModal::None);
        }
        assert!(EngineState::Live.is_live());
        assert!(EngineState::Starting.is_active_anim());
        assert!(!EngineState::Stopped.is_active_anim());
    }

    #[test]
    fn rvc_param_drags_coalesce_within_window_and_undo_cleanly() {
        let mut cfg = AppConfig::default();
        let mut undo = UndoHistory::default();
        let t0 = Instant::now();

        let (ek1, ev1, bits1) =
            apply_rvc_param_change(&mut cfg, &mut undo, "rvc_pitch_st", 4.0, t0).unwrap();
        assert_eq!(ek1, "rvc_pitch_st");
        assert!((ev1 - 4.0).abs() < 1e-6);
        assert_eq!(bits1, DirtyFlags::PARAMS_RVC);

        let _ = apply_rvc_param_change(
            &mut cfg,
            &mut undo,
            "rvc_pitch_st",
            9.0,
            t0 + Duration::from_millis(120),
        )
        .unwrap();
        assert_eq!(undo.len(), 1, "rapid RVC slider drags must coalesce to 1 undo entry");
        assert!((cfg.rvc_pitch_st - 9.0).abs() < 1e-6);

        let applied = undo.undo(&mut cfg).unwrap();
        assert!(matches!(
            applied,
            UndoApplied::RvcParam { ref key, engine_key: "rvc_pitch_st", .. } if key == "rvc_pitch_st"
        ));
        assert!((cfg.rvc_pitch_st - 0.0).abs() < 1e-6);

        let redone = undo.redo(&mut cfg).unwrap();
        assert!(matches!(
            redone,
            UndoApplied::RvcParam { ref key, .. } if key == "rvc_pitch_st"
        ));
        assert!((cfg.rvc_pitch_st - 9.0).abs() < 1e-6);
    }
}
