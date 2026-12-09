//! Managed `.ppseq.json` sequence library storage and size-guarded file I/O helpers.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::commands::utils::{get_app_data_dir, write_atomic};
use crate::sequencer::core::{Instrument, Sequence};

/// Maximum serialized `.ppseq.json` size accepted for managed storage or file import/export (2 MiB).
pub const MAX_SEQUENCE_BYTES: usize = 2 * 1024 * 1024;

/// Maximum raw `.mid` / `.midi` file size accepted for inspection or import (2 MiB).
pub const MAX_MIDI_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of user sequences enumerated from the managed directory.
pub const MAX_LISTED_SEQUENCES: usize = 512;

/// File extension used for managed and exported sequence JSON files.
pub const SEQUENCE_FILE_EXTENSION: &str = ".ppseq.json";

/// Summary metadata for a saved sequence in the managed library (never exposes host paths).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSequenceSummary {
    /// Safe filename stem identifier (`[A-Za-z0-9_-]{1,64}`).
    pub id: String,
    /// User-visible sequence title.
    pub name: String,
    /// Active stage instrument.
    pub instrument: Instrument,
    /// Sequence BPM.
    pub bpm: f32,
    /// Total note count in the sequence.
    pub note_count: usize,
    /// Total sequence length in ticks.
    pub length_ticks: u32,
    /// Last modification timestamp in UNIX seconds.
    pub modified: u64,
}

/// Validates a managed sequence identifier (`1..=64` ASCII alphanumeric, `_`, or `-`).
fn is_windows_reserved_device_name(id: &str) -> bool {
    let upper = id.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn is_valid_sequence_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        && !is_windows_reserved_device_name(id)
}

/// Returns the managed sequence directory (`<app_data_dir>/config/sequences`).
pub fn sequences_dir() -> Result<PathBuf, String> {
    Ok(get_app_data_dir()?.join("config").join("sequences"))
}

fn sequence_path_in(dir: &Path, id: &str) -> Result<PathBuf, String> {
    if !is_valid_sequence_id(id) {
        return Err("谱面 ID 无效，仅允许 1-64 位字母、数字、下划线或连字符。".into());
    }
    Ok(dir.join(format!("{id}{SEQUENCE_FILE_EXTENSION}")))
}

/// Reads a file after verifying its byte length does not exceed `max_bytes`.
pub fn read_bounded_bytes(path: &Path, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("无法打开{label}文件: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("无法读取{label}文件元数据: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{label}路径不是普通文件。"));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("读取{label}文件失败: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "{label}文件超过大小上限（最大 {} 字节）。",
            max_bytes
        ));
    }
    Ok(bytes)
}

/// Loads a `.ppseq.json` sequence from an arbitrary local path (for desktop Tauri file dialogs).
pub fn load_sequence_file(path: &Path) -> Result<Sequence, String> {
    let bytes = read_bounded_bytes(path, MAX_SEQUENCE_BYTES, "谱面")?;
    serde_json::from_slice(&bytes).map_err(|e| format!("谱面 JSON 解析失败: {e}"))
}

/// Saves a `.ppseq.json` sequence atomically to a local path (for desktop Tauri file dialogs).
pub fn save_sequence_file(path: &Path, sequence: &Sequence) -> Result<(), String> {
    let raw = serde_json::to_vec_pretty(sequence).map_err(|e| format!("谱面编码失败: {e}"))?;
    if raw.len() > MAX_SEQUENCE_BYTES {
        return Err(format!(
            "谱面数据超过大小上限（最大 {} 字节）。",
            MAX_SEQUENCE_BYTES
        ));
    }
    write_atomic(path, &raw).map_err(|e| format!("保存谱面文件失败: {e}"))
}

fn build_summary(id: String, sequence: &Sequence, modified: u64) -> SavedSequenceSummary {
    SavedSequenceSummary {
        id,
        name: sequence.name.clone(),
        instrument: sequence.instrument,
        bpm: sequence.bpm,
        note_count: sequence.notes.len(),
        length_ticks: sequence.length_ticks,
        modified,
    }
}

fn file_modified_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Lists all valid `.ppseq.json` files inside `dir`, sorted newest-first.
pub fn list_sequences_in(dir: &Path) -> Vec<SavedSequenceSummary> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten().take(MAX_LISTED_SEQUENCES) {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(id) = file_name.strip_suffix(SEQUENCE_FILE_EXTENSION) else {
            continue;
        };
        if !is_valid_sequence_id(id) {
            continue;
        }
        let Ok(seq) = load_sequence_file(&path) else {
            continue;
        };
        let modified = file_modified_secs(&path);
        items.push(build_summary(id.to_string(), &seq, modified));
    }
    items.sort_by_key(|item| std::cmp::Reverse(item.modified));
    items
}

/// Lists all saved sequences in the managed user library.
pub fn list_sequences() -> Result<Vec<SavedSequenceSummary>, String> {
    Ok(list_sequences_in(&sequences_dir()?))
}

/// Loads a managed sequence by ID from `dir`.
pub fn load_sequence_in(dir: &Path, id: &str) -> Result<Sequence, String> {
    let path = sequence_path_in(dir, id)?;
    load_sequence_file(&path)
}

/// Loads a managed sequence by ID.
pub fn load_sequence(id: &str) -> Result<Sequence, String> {
    load_sequence_in(&sequences_dir()?, id)
}

/// Saves a managed sequence by ID into `dir` using atomic replacement.
pub fn save_sequence_in(
    dir: &Path,
    id: &str,
    sequence: &Sequence,
) -> Result<SavedSequenceSummary, String> {
    let path = sequence_path_in(dir, id)?;
    save_sequence_file(&path, sequence)?;
    let modified = file_modified_secs(&path);
    Ok(build_summary(id.to_string(), sequence, modified))
}

/// Saves a managed sequence by ID.
pub fn save_sequence(id: &str, sequence: &Sequence) -> Result<SavedSequenceSummary, String> {
    save_sequence_in(&sequences_dir()?, id, sequence)
}

/// Deletes a managed sequence by ID from `dir` (idempotent if already absent).
pub fn delete_sequence_in(dir: &Path, id: &str) -> Result<(), String> {
    let path = sequence_path_in(dir, id)?;
    if path.is_file() {
        fs::remove_file(&path).map_err(|e| format!("删除谱面失败: {e}"))?;
    }
    Ok(())
}

/// Deletes a managed sequence by ID.
pub fn delete_sequence(id: &str) -> Result<(), String> {
    delete_sequence_in(&sequences_dir()?, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequencer::core::builtin_presets;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "maapetit_seq_storage_{}_{}",
            std::process::id(),
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rejects_invalid_and_traversal_ids() {
        assert!(is_valid_sequence_id("my_song-01"));
        assert!(!is_valid_sequence_id(""));
        assert!(!is_valid_sequence_id("../escape"));
        assert!(!is_valid_sequence_id("a/b"));
        assert!(!is_valid_sequence_id("song.ppseq"));
        assert!(!is_valid_sequence_id(&"a".repeat(65)));
    }

    #[test]
    fn saves_lists_loads_and_deletes_managed_sequence() {
        let dir = temp_test_dir("crud");
        let seq = builtin_presets().into_iter().next().unwrap();

        let summary = save_sequence_in(&dir, "demo_track-1", &seq).unwrap();
        assert_eq!(summary.id, "demo_track-1");
        assert_eq!(summary.name, seq.name);
        assert_eq!(summary.note_count, seq.notes.len());

        let listed = list_sequences_in(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "demo_track-1");

        let loaded = load_sequence_in(&dir, "demo_track-1").unwrap();
        assert_eq!(loaded, seq);

        delete_sequence_in(&dir, "demo_track-1").unwrap();
        assert!(list_sequences_in(&dir).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_bounded_bytes_enforces_size_limit() {
        let dir = temp_test_dir("limit");
        let path = dir.join("oversized.mid");
        fs::write(&path, vec![0u8; 64]).unwrap();
        assert!(read_bounded_bytes(&path, 32, "MIDI").is_err());
        assert_eq!(read_bounded_bytes(&path, 64, "MIDI").unwrap().len(), 64);
        let _ = fs::remove_dir_all(&dir);
    }
}
