//! Non-destructive, deduplicating multi-drive library collation engine
//! with automatic `.sfz` self-contained pack bundling and rich MIDI taxonomy.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::catalog::{AssetFilter, AssetKind, AssetRecord, Catalog};
use crate::dsp::{AudioRole, SoundCharacter};
use crate::error::Result;
use crate::formats::midi::MidiRole;
use crate::formats::sfz::bundle_sfz;
use crate::profiles::{ConvertOverrides, TargetProfile, convert_file, sanitize_filename};

#[derive(Debug, Clone)]
pub struct CollateConfig {
    pub dest_root: PathBuf,
    pub deduplicate: bool,
    pub organize_by_taxonomy: bool,
    /// When true (default), `.sfz` instruments are bundled with all their referenced
    /// samples into self-contained subfolders (`Instruments/SFZ/<name>/`) so relative
    /// sample paths never break during migration.
    pub bundle_sfz: bool,
    pub transcode_audio_profile: Option<TargetProfile>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CollateAction {
    Copy {
        src: PathBuf,
        dst: PathBuf,
        category: String,
        kind: AssetKind,
        bytes: u64,
    },
    Convert {
        src: PathBuf,
        dst: PathBuf,
        category: String,
        profile_id: String,
        bytes: u64,
    },
    BundleSfz {
        src: PathBuf,
        dst_dir: PathBuf,
        category: String,
        bytes: u64,
    },
    SkipDuplicate {
        src: PathBuf,
        master: PathBuf,
        fingerprint: String,
        bytes_saved: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollatePlan {
    pub dest_root: PathBuf,
    pub created_at: String,
    pub actions: Vec<CollateAction>,
    pub files_to_write: usize,
    pub sfz_packs_to_bundle: usize,
    pub duplicates_skipped: usize,
    pub bytes_to_write: u64,
    pub bytes_saved_by_dedup: u64,
    pub category_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollationManifest {
    pub plan: CollatePlan,
    pub manifest_path: PathBuf,
    pub written_count: usize,
    pub sfz_samples_bundled: usize,
    pub error_count: usize,
    pub errors: Vec<String>,
}

fn taxonomy_subdir(asset: &AssetRecord) -> &'static str {
    match asset.kind {
        AssetKind::Audio => match asset.audio_role {
            Some(AudioRole::OneShot) => match asset.sound_character {
                Some(SoundCharacter::Percussive) => "Audio/One-Shots/Percussive",
                Some(SoundCharacter::Tonal) => "Audio/One-Shots/Tonal",
                _ => "Audio/One-Shots/FX",
            },
            Some(AudioRole::Loop) => "Audio/Loops",
            Some(AudioRole::Stem) => "Audio/Stems",
            Some(AudioRole::LongForm) => "Audio/LongForm",
            None => "Audio/Uncategorized",
        },
        AssetKind::Midi => match asset.midi_role {
            Some(MidiRole::Drums) => "MIDI/Drums",
            Some(MidiRole::Bass) => "MIDI/Bass",
            Some(MidiRole::Chords) => "MIDI/Chords",
            Some(MidiRole::MultiTrack) => "MIDI/MultiTrack",
            Some(MidiRole::Melody) => "MIDI/Melody",
            None => {
                if asset.midi_has_drums.unwrap_or(false) {
                    "MIDI/Drums"
                } else {
                    "MIDI/Melody"
                }
            }
        },
        AssetKind::Sf2 => "Instruments/SF2",
        AssetKind::Sfz => "Instruments/SFZ",
        AssetKind::AbletonSet => "Ableton/Sets",
        AssetKind::AbletonRack => "Ableton/Racks",
        AssetKind::AbletonPreset => "Ableton/Presets",
        AssetKind::AbletonClip => "Ableton/Clips",
    }
}

fn unique_dest_path(
    base_dir: &Path,
    stem: &str,
    ext: &str,
    used: &mut HashSet<PathBuf>,
) -> PathBuf {
    let clean_stem = sanitize_filename(stem, false, 180);
    let candidate = if ext.is_empty() {
        base_dir.join(&clean_stem)
    } else {
        base_dir.join(format!("{clean_stem}.{ext}"))
    };
    if used.insert(candidate.clone()) {
        return candidate;
    }
    for idx in 1..10_000u32 {
        let alt = if ext.is_empty() {
            base_dir.join(format!("{clean_stem}_{idx:03}"))
        } else {
            base_dir.join(format!("{clean_stem}_{idx:03}.{ext}"))
        };
        if used.insert(alt.clone()) {
            return alt;
        }
    }
    candidate
}

pub fn plan_collation(catalog: &Catalog, config: &CollateConfig) -> Result<CollatePlan> {
    let assets = catalog.list_assets(&AssetFilter::default())?;

    // Group by content fingerprint (decoded PCM for audio, musical notes for MIDI, BLAKE3 file hash otherwise).
    let mut grouped: BTreeMap<String, Vec<AssetRecord>> = BTreeMap::new();
    for asset in assets {
        let fp = asset
            .content_hash
            .clone()
            .unwrap_or_else(|| asset.file_hash.clone());
        grouped.entry(fp).or_default().push(asset);
    }

    let mut actions = Vec::new();
    let mut used_dests: HashSet<PathBuf> = HashSet::new();
    let mut files_to_write = 0usize;
    let mut sfz_packs_to_bundle = 0usize;
    let mut duplicates_skipped = 0usize;
    let mut bytes_to_write = 0u64;
    let mut bytes_saved_by_dedup = 0u64;
    let mut category_counts: BTreeMap<String, usize> = BTreeMap::new();

    for (fp, mut group) in grouped {
        group.sort_by(|a, b| {
            b.quality_score()
                .cmp(&a.quality_score())
                .then_with(|| b.file_size.cmp(&a.file_size))
                .then_with(|| a.path.cmp(&b.path))
        });

        let master_path = group[0].path.clone();
        for (idx, asset) in group.into_iter().enumerate() {
            if config.deduplicate && idx > 0 {
                duplicates_skipped += 1;
                bytes_saved_by_dedup += asset.file_size;
                actions.push(CollateAction::SkipDuplicate {
                    src: asset.path,
                    master: master_path.clone(),
                    fingerprint: fp.clone(),
                    bytes_saved: asset.file_size,
                });
                continue;
            }

            let category = if config.organize_by_taxonomy {
                taxonomy_subdir(&asset).to_string()
            } else {
                asset.kind.as_str().to_string()
            };
            let target_dir = config.dest_root.join(&category);
            let stem = asset
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("asset");

            if asset.kind == AssetKind::Sfz && config.bundle_sfz {
                let dst_dir = unique_dest_path(&target_dir, stem, "", &mut used_dests);
                files_to_write += 1;
                sfz_packs_to_bundle += 1;
                bytes_to_write += asset.file_size;
                *category_counts.entry(category.clone()).or_default() += 1;
                actions.push(CollateAction::BundleSfz {
                    src: asset.path,
                    dst_dir,
                    category,
                    bytes: asset.file_size,
                });
            } else if asset.kind == AssetKind::Audio
                && let Some(ref prof) = config.transcode_audio_profile
            {
                let dst = unique_dest_path(&target_dir, stem, "wav", &mut used_dests);
                files_to_write += 1;
                bytes_to_write += asset.file_size;
                *category_counts.entry(category.clone()).or_default() += 1;
                actions.push(CollateAction::Convert {
                    src: asset.path,
                    dst,
                    category,
                    profile_id: prof.id.clone(),
                    bytes: asset.file_size,
                });
            } else {
                let ext = if asset.extension.is_empty() {
                    "bin"
                } else {
                    &asset.extension
                };
                let dst = unique_dest_path(&target_dir, stem, ext, &mut used_dests);
                files_to_write += 1;
                bytes_to_write += asset.file_size;
                *category_counts.entry(category.clone()).or_default() += 1;
                actions.push(CollateAction::Copy {
                    src: asset.path,
                    dst,
                    category,
                    kind: asset.kind,
                    bytes: asset.file_size,
                });
            }
        }
    }

    Ok(CollatePlan {
        dest_root: config.dest_root.clone(),
        created_at: Utc::now().to_rfc3339(),
        actions,
        files_to_write,
        sfz_packs_to_bundle,
        duplicates_skipped,
        bytes_to_write,
        bytes_saved_by_dedup,
        category_counts,
    })
}

pub fn execute_collation(plan: &CollatePlan, config: &CollateConfig) -> Result<CollationManifest> {
    let manifest_path = plan.dest_root.join("toneloom-manifest.json");
    if config.dry_run {
        return Ok(CollationManifest {
            plan: plan.clone(),
            manifest_path,
            written_count: 0,
            sfz_samples_bundled: 0,
            error_count: 0,
            errors: Vec::new(),
        });
    }

    std::fs::create_dir_all(&plan.dest_root)?;
    let mut written_count = 0usize;
    let mut sfz_samples_bundled = 0usize;
    let mut error_count = 0usize;
    let mut errors = Vec::new();

    for action in &plan.actions {
        match action {
            CollateAction::Copy { src, dst, .. } => {
                if let Some(parent) = dst.parent()
                    && let Err(e) = std::fs::create_dir_all(parent)
                {
                    error_count += 1;
                    errors.push(format!("{}: {e}", dst.display()));
                    continue;
                }
                match std::fs::copy(src, dst) {
                    Ok(_) => written_count += 1,
                    Err(e) => {
                        error_count += 1;
                        errors.push(format!("{} -> {}: {e}", src.display(), dst.display()));
                    }
                }
            }
            CollateAction::Convert { src, dst, .. } => {
                if let Some(ref prof) = config.transcode_audio_profile {
                    match convert_file(src, dst, prof, &ConvertOverrides::default()) {
                        Ok(_) => written_count += 1,
                        Err(e) => {
                            error_count += 1;
                            errors.push(format!("{} -> {}: {e}", src.display(), dst.display()));
                        }
                    }
                }
            }
            CollateAction::BundleSfz { src, dst_dir, .. } => {
                match bundle_sfz(src, dst_dir, config.transcode_audio_profile.as_ref()) {
                    Ok(rep) => {
                        written_count += 1;
                        sfz_samples_bundled += rep.samples_bundled;
                    }
                    Err(e) => {
                        error_count += 1;
                        errors.push(format!("{} -> {}: {e}", src.display(), dst_dir.display()));
                    }
                }
            }
            CollateAction::SkipDuplicate { .. } => {}
        }
    }

    let manifest = CollationManifest {
        plan: plan.clone(),
        manifest_path: manifest_path.clone(),
        written_count,
        sfz_samples_bundled,
        error_count,
        errors,
    };
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| crate::error::ToneloomError::Serde(e.to_string()))?;
    std::fs::write(&manifest_path, json)?;

    Ok(manifest)
}
