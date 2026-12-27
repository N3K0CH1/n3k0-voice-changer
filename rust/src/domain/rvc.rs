// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared RVC v2 Persona state decoding, ContentVec discovery, and FAISS/NPY index pairing.

use std::path::{Path, PathBuf};

use crate::config::RVC_VEC_FILENAME;

/// Typed mirror of C11 `N3k0Telemetry::rvc_state` (`src/n3k0_engine_api.h:85`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RvcState {
    Error,   // -1
    Off,     // 0
    Active,  // 1 (live inference running)
    Loaded,  // 2 (model loaded in memory, rvc_enable == 0)
    Loading, // 3 (background worker loading ONNX sessions)
}

impl From<i32> for RvcState {
    fn from(code: i32) -> Self {
        match code {
            -1 => Self::Error,
            1 => Self::Active,
            2 => Self::Loaded,
            3 => Self::Loading,
            _ => Self::Off,
        }
    }
}

/// Returns `true` when `path` refers to a ContentVec/HuBERT base encoder `.onnx`
/// (including Chrome duplicate suffixes such as `vec-768-layer-12 (1).onnx`).
pub fn is_contentvec_filename(path: &Path) -> bool {
    let is_onnx = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("onnx"));
    if !is_onnx {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    name.contains("contentvec")
        || name.contains("vec-768")
        || name.contains("vec_768")
        || name.contains("hubert_base")
        || name.contains("hubert-base")
}

/// Resolves an installed ContentVec encoder inside `rvc_models_dir` (checking exact canonical
/// name, `contentvec.onnx`, and a case-insensitive directory scan).
pub fn resolve_contentvec_path(rvc_models_dir: &Path) -> Option<PathBuf> {
    let std_vec = rvc_models_dir.join(RVC_VEC_FILENAME);
    if std_vec.is_file() && std_vec.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Some(std_vec);
    }
    let alt_vec = rvc_models_dir.join("contentvec.onnx");
    if alt_vec.is_file() && alt_vec.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Some(alt_vec);
    }
    if let Ok(rd) = std::fs::read_dir(rvc_models_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_file()
                && p.metadata().map(|m| m.len() > 0).unwrap_or(false)
                && is_contentvec_filename(&p)
            {
                return Some(p);
            }
        }
    }
    None
}

/// Finds a sibling FAISS `.index` or NumPy `.npy` feature bank paired with `voice_path`
/// (checking exact stem match first, then standard `added_IVF*<stem>*.index` RVC exports).
pub fn find_sibling_index(voice_path: &Path) -> Option<PathBuf> {
    let direct_idx = voice_path.with_extension("index");
    if direct_idx.is_file() {
        return Some(direct_idx);
    }
    let direct_npy = voice_path.with_extension("npy");
    if direct_npy.is_file() {
        return Some(direct_npy);
    }
    let stem = voice_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if stem.len() < 3 {
        return None;
    }
    let dir = voice_path.parent()?;
    let rd = std::fs::read_dir(dir).ok()?;
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() {
            continue;
        }
        let is_idx = p.extension().and_then(|s| s.to_str()).is_some_and(|e| {
            e.eq_ignore_ascii_case("index") || e.eq_ignore_ascii_case("npy")
        });
        if !is_idx {
            continue;
        }
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if fname.contains(&stem) {
            return Some(p);
        }
    }
    None
}
