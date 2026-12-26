//! Multi-drive asset scanner, decoded-PCM content hashing, and portable SQLite catalog.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rayon::prelude::*;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::dsp::{AudioRole, SoundCharacter, analyze_buffer, decode_audio};
use crate::error::Result;
use crate::formats::midi::{MidiRole, inspect_midi};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Audio,
    Midi,
    Sf2,
    Sfz,
    AbletonSet,
    AbletonRack,
    AbletonPreset,
    AbletonClip,
}

impl AssetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Midi => "midi",
            Self::Sf2 => "sf2",
            Self::Sfz => "sfz",
            Self::AbletonSet => "ableton_set",
            Self::AbletonRack => "ableton_rack",
            Self::AbletonPreset => "ableton_preset",
            Self::AbletonClip => "ableton_clip",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "audio" => Self::Audio,
            "midi" => Self::Midi,
            "sf2" => Self::Sf2,
            "sfz" => Self::Sfz,
            "ableton_set" => Self::AbletonSet,
            "ableton_rack" => Self::AbletonRack,
            "ableton_preset" => Self::AbletonPreset,
            "ableton_clip" => Self::AbletonClip,
            _ => Self::Audio,
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "wav" | "flac" | "aif" | "aiff" | "mp3" | "ogg" | "m4a" | "caf" => Some(Self::Audio),
            "mid" | "midi" => Some(Self::Midi),
            "sf2" | "sf3" => Some(Self::Sf2),
            "sfz" => Some(Self::Sfz),
            "als" => Some(Self::AbletonSet),
            "adg" => Some(Self::AbletonRack),
            "adv" => Some(Self::AbletonPreset),
            "alc" => Some(Self::AbletonClip),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetRecord {
    pub id: i64,
    pub path: PathBuf,
    pub filename: String,
    pub extension: String,
    pub kind: AssetKind,
    pub file_size: u64,
    pub file_hash: String,
    pub content_hash: Option<String>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u16>,
    pub channels: Option<usize>,
    pub duration_secs: Option<f64>,
    pub peak_db: Option<f64>,
    pub integrated_lufs: Option<f64>,
    pub stereo_correlation: Option<f64>,
    pub estimated_note: Option<String>,
    pub audio_role: Option<AudioRole>,
    pub sound_character: Option<SoundCharacter>,
    pub midi_bpm: Option<f64>,
    pub midi_tracks: Option<usize>,
    pub midi_has_drums: Option<bool>,
    pub midi_role: Option<MidiRole>,
    pub midi_key: Option<String>,
    pub waveform_peaks: Vec<(f32, f32)>,
    pub scanned_at: String,
}

impl AssetRecord {
    /// Quality score used to select the canonical master when deduplicating.
    /// Prefers lossless formats > higher bit depth > higher sample rate > larger size.
    pub fn quality_score(&self) -> u64 {
        let format_rank: u64 = match self.extension.to_ascii_lowercase().as_str() {
            "wav" | "aif" | "aiff" => 500,
            "flac" => 480,
            "sf2" | "sfz" => 400,
            "sf3" => 350,
            "m4a" | "caf" => 250,
            "ogg" => 200,
            "mp3" => 150,
            _ => 300,
        };
        let bd = u64::from(self.bit_depth.unwrap_or(16));
        let sr = u64::from(self.sample_rate.unwrap_or(44_100)) / 1000;
        let ch = (self.channels.unwrap_or(1) as u64).min(8);
        format_rank * 1_000_000 + bd * 10_000 + sr * 100 + ch * 10
    }
}

#[derive(Debug, Clone, Default)]
pub struct AssetFilter {
    pub query: Option<String>,
    pub kind: Option<AssetKind>,
    pub audio_role: Option<AudioRole>,
    pub sound_character: Option<SoundCharacter>,
    pub midi_role: Option<MidiRole>,
    pub min_bpm: Option<f64>,
    pub max_bpm: Option<f64>,
    pub note: Option<String>,
    pub min_duration_secs: Option<f64>,
    pub max_duration_secs: Option<f64>,
    pub only_duplicates: bool,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateGroup {
    pub fingerprint: String,
    pub master: AssetRecord,
    pub duplicates: Vec<AssetRecord>,
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSummary {
    pub roots: Vec<PathBuf>,
    pub discovered: usize,
    pub indexed: usize,
    pub failed: usize,
    pub by_kind: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogStats {
    pub total_assets: usize,
    pub total_bytes: u64,
    pub by_kind: BTreeMap<String, usize>,
    pub duplicate_groups: usize,
    pub duplicate_files: usize,
    pub reclaimable_bytes: u64,
}

pub struct Catalog {
    conn: Connection,
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let cat = Self { conn };
        cat.init_schema()?;
        Ok(cat)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let cat = Self { conn };
        cat.init_schema()?;
        Ok(cat)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS assets (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL UNIQUE,
                filename TEXT NOT NULL,
                extension TEXT NOT NULL,
                kind TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                file_hash TEXT NOT NULL,
                content_hash TEXT,
                sample_rate INTEGER,
                bit_depth INTEGER,
                channels INTEGER,
                duration_secs REAL,
                peak_db REAL,
                integrated_lufs REAL,
                stereo_correlation REAL,
                estimated_note TEXT,
                audio_role TEXT,
                sound_character TEXT,
                midi_bpm REAL,
                midi_tracks INTEGER,
                midi_has_drums INTEGER,
                midi_role TEXT,
                midi_key TEXT,
                waveform_peaks_json TEXT,
                scanned_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_assets_content_hash ON assets(content_hash);
            CREATE INDEX IF NOT EXISTS idx_assets_file_hash ON assets(file_hash);
            CREATE INDEX IF NOT EXISTS idx_assets_kind ON assets(kind);
            ",
        )?;
        // Forward-compatible migration for existing catalogs created before midi_role/midi_key
        let _ = self
            .conn
            .execute("ALTER TABLE assets ADD COLUMN midi_role TEXT", []);
        let _ = self
            .conn
            .execute("ALTER TABLE assets ADD COLUMN midi_key TEXT", []);
        Ok(())
    }

    pub fn scan_roots(&mut self, roots: &[PathBuf]) -> Result<ScanSummary> {
        let mut files: Vec<(PathBuf, AssetKind)> = Vec::new();
        for root in roots {
            if root.is_file() {
                if let Some(ext) = root.extension().and_then(|e| e.to_str())
                    && let Some(kind) = AssetKind::from_extension(ext)
                {
                    files.push((root.clone(), kind));
                }
                continue;
            }
            for entry in WalkDir::new(root)
                .follow_links(false)
                .into_iter()
                .filter_map(|e| e.ok())
            {
                if !entry.file_type().is_file() {
                    continue;
                }
                if let Some(ext) = entry.path().extension().and_then(|e| e.to_str())
                    && let Some(kind) = AssetKind::from_extension(ext)
                {
                    files.push((entry.into_path(), kind));
                }
            }
        }

        let discovered = files.len();
        let analyzed: Vec<std::result::Result<AssetRecord, String>> = files
            .par_iter()
            .map(|(path, kind)| analyze_asset(path, *kind))
            .collect();

        let tx = self.conn.transaction()?;
        let mut indexed = 0usize;
        let mut failed = 0usize;
        let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();

        {
            let mut stmt = tx.prepare(
                "INSERT INTO assets (
                    path, filename, extension, kind, file_size, file_hash, content_hash,
                    sample_rate, bit_depth, channels, duration_secs, peak_db, integrated_lufs,
                    stereo_correlation, estimated_note, audio_role, sound_character,
                    midi_bpm, midi_tracks, midi_has_drums, midi_role, midi_key, waveform_peaks_json, scanned_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                    ?8, ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21, ?22, ?23, ?24
                )
                ON CONFLICT(path) DO UPDATE SET
                    file_size = excluded.file_size,
                    file_hash = excluded.file_hash,
                    content_hash = excluded.content_hash,
                    sample_rate = excluded.sample_rate,
                    bit_depth = excluded.bit_depth,
                    channels = excluded.channels,
                    duration_secs = excluded.duration_secs,
                    peak_db = excluded.peak_db,
                    integrated_lufs = excluded.integrated_lufs,
                    stereo_correlation = excluded.stereo_correlation,
                    estimated_note = excluded.estimated_note,
                    audio_role = excluded.audio_role,
                    sound_character = excluded.sound_character,
                    midi_bpm = excluded.midi_bpm,
                    midi_tracks = excluded.midi_tracks,
                    midi_has_drums = excluded.midi_has_drums,
                    midi_role = excluded.midi_role,
                    midi_key = excluded.midi_key,
                    waveform_peaks_json = excluded.waveform_peaks_json,
                    scanned_at = excluded.scanned_at",
            )?;

            for item in analyzed {
                match item {
                    Ok(rec) => {
                        let peaks_json = if rec.waveform_peaks.is_empty() {
                            None
                        } else {
                            serde_json::to_string(&rec.waveform_peaks).ok()
                        };
                        let role_str = rec.audio_role.map(role_to_str);
                        let char_str = rec.sound_character.map(char_to_str);
                        let midi_role_str = rec.midi_role.map(MidiRole::as_str);
                        stmt.execute(params![
                            rec.path.to_string_lossy().to_string(),
                            rec.filename,
                            rec.extension,
                            rec.kind.as_str(),
                            rec.file_size as i64,
                            rec.file_hash,
                            rec.content_hash,
                            rec.sample_rate.map(i64::from),
                            rec.bit_depth.map(i64::from),
                            rec.channels.map(|c| c as i64),
                            rec.duration_secs,
                            rec.peak_db,
                            rec.integrated_lufs,
                            rec.stereo_correlation,
                            rec.estimated_note,
                            role_str,
                            char_str,
                            rec.midi_bpm,
                            rec.midi_tracks.map(|t| t as i64),
                            rec.midi_has_drums.map(i64::from),
                            midi_role_str,
                            rec.midi_key,
                            peaks_json,
                            rec.scanned_at,
                        ])?;
                        *by_kind.entry(rec.kind.as_str().to_string()).or_default() += 1;
                        indexed += 1;
                    }
                    Err(_) => failed += 1,
                }
            }
        }
        tx.commit()?;

        Ok(ScanSummary {
            roots: roots.to_vec(),
            discovered,
            indexed,
            failed,
            by_kind,
        })
    }

    pub fn list_assets(&self, filter: &AssetFilter) -> Result<Vec<AssetRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT
                id, path, filename, extension, kind, file_size, file_hash, content_hash,
                sample_rate, bit_depth, channels, duration_secs, peak_db, integrated_lufs,
                stereo_correlation, estimated_note, audio_role, sound_character,
                midi_bpm, midi_tracks, midi_has_drums, midi_role, midi_key, waveform_peaks_json, scanned_at
             FROM assets
             ORDER BY kind, filename",
        )?;

        let rows = stmt.query_map([], row_to_asset)?;
        let mut all = Vec::new();
        for r in rows {
            all.push(r?);
        }

        let dup_fps: Option<std::collections::HashSet<String>> = if filter.only_duplicates {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for a in &all {
                let fp = a
                    .content_hash
                    .clone()
                    .unwrap_or_else(|| a.file_hash.clone());
                *counts.entry(fp).or_default() += 1;
            }
            Some(
                counts
                    .into_iter()
                    .filter(|(_, c)| *c > 1)
                    .map(|(k, _)| k)
                    .collect(),
            )
        } else {
            None
        };

        let q = filter.query.as_ref().map(|s| s.to_ascii_lowercase());
        let note_q = filter.note.as_ref().map(|s| s.to_ascii_uppercase());
        let mut filtered: Vec<AssetRecord> = all
            .into_iter()
            .filter(|a| {
                if let Some(k) = filter.kind
                    && a.kind != k
                {
                    return false;
                }
                if let Some(r) = filter.audio_role
                    && a.audio_role != Some(r)
                {
                    return false;
                }
                if let Some(c) = filter.sound_character
                    && a.sound_character != Some(c)
                {
                    return false;
                }
                if let Some(mr) = filter.midi_role
                    && a.midi_role != Some(mr)
                {
                    return false;
                }
                if let Some(min_b) = filter.min_bpm
                    && a.midi_bpm.is_none_or(|b| b < min_b)
                {
                    return false;
                }
                if let Some(max_b) = filter.max_bpm
                    && a.midi_bpm.is_none_or(|b| b > max_b)
                {
                    return false;
                }
                if let Some(ref nq) = note_q
                    && !nq.is_empty()
                {
                    let matches_audio_note = a
                        .estimated_note
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_uppercase().starts_with(nq));
                    let matches_midi_key = a
                        .midi_key
                        .as_deref()
                        .is_some_and(|k| k.to_ascii_uppercase().starts_with(nq));
                    if !matches_audio_note && !matches_midi_key {
                        return false;
                    }
                }
                if let Some(min_d) = filter.min_duration_secs
                    && a.duration_secs.is_none_or(|d| d < min_d)
                {
                    return false;
                }
                if let Some(max_d) = filter.max_duration_secs
                    && a.duration_secs.is_none_or(|d| d > max_d)
                {
                    return false;
                }
                if let Some(ref fps) = dup_fps {
                    let fp = a.content_hash.as_deref().unwrap_or(&a.file_hash);
                    if !fps.contains(fp) {
                        return false;
                    }
                }
                if let Some(ref needle) = q
                    && !needle.is_empty()
                {
                    let hay = format!(
                        "{} {} {} {}",
                        a.filename.to_ascii_lowercase(),
                        a.path.to_string_lossy().to_ascii_lowercase(),
                        a.estimated_note
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase(),
                        a.kind.as_str()
                    );
                    if !hay.contains(needle) {
                        return false;
                    }
                }
                true
            })
            .collect();

        if let Some(limit) = filter.limit {
            filtered.truncate(limit);
        }

        Ok(filtered)
    }

    pub fn duplicate_groups(&self) -> Result<Vec<DuplicateGroup>> {
        let all = self.list_assets(&AssetFilter::default())?;
        let mut grouped: BTreeMap<String, Vec<AssetRecord>> = BTreeMap::new();
        for a in all {
            let fp = a
                .content_hash
                .clone()
                .unwrap_or_else(|| a.file_hash.clone());
            grouped.entry(fp).or_default().push(a);
        }

        let mut groups = Vec::new();
        for (fingerprint, mut members) in grouped {
            if members.len() <= 1 {
                continue;
            }
            // Highest quality score first; tie-break by larger file size then shorter path.
            members.sort_by(|a, b| {
                b.quality_score()
                    .cmp(&a.quality_score())
                    .then_with(|| b.file_size.cmp(&a.file_size))
                    .then_with(|| a.path.as_os_str().len().cmp(&b.path.as_os_str().len()))
                    .then_with(|| a.path.cmp(&b.path))
            });
            let master = members.remove(0);
            let reclaimable_bytes = members.iter().map(|m| m.file_size).sum();
            groups.push(DuplicateGroup {
                fingerprint,
                master,
                duplicates: members,
                reclaimable_bytes,
            });
        }
        groups.sort_by_key(|a| std::cmp::Reverse(a.reclaimable_bytes));
        Ok(groups)
    }

    pub fn stats(&self) -> Result<CatalogStats> {
        let all = self.list_assets(&AssetFilter::default())?;
        let total_assets = all.len();
        let total_bytes = all.iter().map(|a| a.file_size).sum();
        let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
        for a in &all {
            *by_kind.entry(a.kind.as_str().to_string()).or_default() += 1;
        }
        let dups = self.duplicate_groups()?;
        let duplicate_groups = dups.len();
        let duplicate_files = dups.iter().map(|g| g.duplicates.len()).sum();
        let reclaimable_bytes = dups.iter().map(|g| g.reclaimable_bytes).sum();
        Ok(CatalogStats {
            total_assets,
            total_bytes,
            by_kind,
            duplicate_groups,
            duplicate_files,
            reclaimable_bytes,
        })
    }
}

fn hash_file_blake3(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn analyze_asset(path: &Path, kind: AssetKind) -> std::result::Result<AssetRecord, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let file_size = meta.len();
    let file_hash = hash_file_blake3(path).map_err(|e| e.to_string())?;
    let filename = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let scanned_at = Utc::now().to_rfc3339();

    let mut rec = AssetRecord {
        id: 0,
        path: path.to_path_buf(),
        filename,
        extension,
        kind,
        file_size,
        file_hash,
        content_hash: None,
        sample_rate: None,
        bit_depth: None,
        channels: None,
        duration_secs: None,
        peak_db: None,
        integrated_lufs: None,
        stereo_correlation: None,
        estimated_note: None,
        audio_role: None,
        sound_character: None,
        midi_bpm: None,
        midi_tracks: None,
        midi_has_drums: None,
        midi_role: None,
        midi_key: None,
        waveform_peaks: Vec::new(),
        scanned_at,
    };

    match kind {
        AssetKind::Audio => {
            if let Ok(buf) = decode_audio(path) {
                let analysis = analyze_buffer(&buf);
                rec.content_hash = Some(analysis.pcm_hash);
                rec.sample_rate = Some(analysis.sample_rate);
                rec.bit_depth = buf.source_bit_depth;
                rec.channels = Some(analysis.channels);
                rec.duration_secs = Some(analysis.duration_secs);
                rec.peak_db = Some(analysis.peak_db);
                rec.integrated_lufs = Some(analysis.integrated_lufs);
                rec.stereo_correlation = analysis.stereo_correlation;
                rec.estimated_note = analysis.estimated_note;
                rec.audio_role = Some(analysis.asset_role);
                rec.sound_character = Some(analysis.character);
                rec.waveform_peaks = analysis.waveform_peaks;
            }
        }
        AssetKind::Midi => {
            if let Ok(midi) = inspect_midi(path) {
                rec.content_hash = Some(midi.content_hash);
                rec.duration_secs = midi.duration_secs;
                rec.midi_bpm = midi.bpm;
                rec.midi_tracks = Some(midi.track_count);
                rec.midi_has_drums = Some(midi.has_drums);
                rec.midi_role = Some(midi.role);
                rec.midi_key = midi.estimated_key;
            }
        }
        _ => {}
    }

    Ok(rec)
}

fn role_to_str(role: AudioRole) -> &'static str {
    match role {
        AudioRole::OneShot => "one_shot",
        AudioRole::Loop => "loop",
        AudioRole::Stem => "stem",
        AudioRole::LongForm => "long_form",
    }
}

fn role_from_str(s: &str) -> Option<AudioRole> {
    match s {
        "one_shot" => Some(AudioRole::OneShot),
        "loop" => Some(AudioRole::Loop),
        "stem" => Some(AudioRole::Stem),
        "long_form" => Some(AudioRole::LongForm),
        _ => None,
    }
}

fn char_to_str(c: SoundCharacter) -> &'static str {
    match c {
        SoundCharacter::Percussive => "percussive",
        SoundCharacter::Tonal => "tonal",
        SoundCharacter::NoiseOrFx => "noise_or_fx",
    }
}

fn char_from_str(s: &str) -> Option<SoundCharacter> {
    match s {
        "percussive" => Some(SoundCharacter::Percussive),
        "tonal" => Some(SoundCharacter::Tonal),
        "noise_or_fx" => Some(SoundCharacter::NoiseOrFx),
        _ => None,
    }
}

fn row_to_asset(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssetRecord> {
    let kind_str: String = row.get(4)?;
    let role_str: Option<String> = row.get(16)?;
    let char_str: Option<String> = row.get(17)?;
    let midi_role_str: Option<String> = row.get(21)?;
    let midi_key: Option<String> = row.get(22)?;
    let peaks_json: Option<String> = row.get(23)?;
    let waveform_peaks: Vec<(f32, f32)> = peaks_json
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default();

    Ok(AssetRecord {
        id: row.get(0)?,
        path: PathBuf::from(row.get::<_, String>(1)?),
        filename: row.get(2)?,
        extension: row.get(3)?,
        kind: AssetKind::from_db(&kind_str),
        file_size: row.get::<_, i64>(5)? as u64,
        file_hash: row.get(6)?,
        content_hash: row.get(7)?,
        sample_rate: row.get::<_, Option<i64>>(8)?.map(|v| v as u32),
        bit_depth: row.get::<_, Option<i64>>(9)?.map(|v| v as u16),
        channels: row.get::<_, Option<i64>>(10)?.map(|v| v as usize),
        duration_secs: row.get(11)?,
        peak_db: row.get(12)?,
        integrated_lufs: row.get(13)?,
        stereo_correlation: row.get(14)?,
        estimated_note: row.get(15)?,
        audio_role: role_str.as_deref().and_then(role_from_str),
        sound_character: char_str.as_deref().and_then(char_from_str),
        midi_bpm: row.get(18)?,
        midi_tracks: row.get::<_, Option<i64>>(19)?.map(|v| v as usize),
        midi_has_drums: row.get::<_, Option<i64>>(20)?.map(|v| v != 0),
        midi_role: midi_role_str.as_deref().and_then(MidiRole::from_db),
        midi_key,
        waveform_peaks,
        scanned_at: row.get(24)?,
    })
}
