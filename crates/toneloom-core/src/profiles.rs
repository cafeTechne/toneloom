//! Declarative TOML target profiles, preflight compatibility linter, and batch converter.

use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::dsp::{
    AudioAnalysis, ChannelMode, NormalizeMode, analyze_buffer, decode_audio, fold_channels,
    normalize, remove_dc_offset, remove_residual_dc_mean, resample, trim_silence_zero_crossing,
};
use crate::error::{Result, ToneloomError};
use crate::riff::{DitherMode, WavWriteOptions, inspect_wav, write_canonical_pcm_wav};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetProfile {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub audio: AudioProfile,
    pub riff: RiffProfile,
    pub filesystem: FilesystemProfile,
    pub limits: LimitsProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioProfile {
    pub target_sample_rate: u32,
    pub allowed_sample_rates: Vec<u32>,
    pub bit_depth: u16,
    pub allowed_bit_depths: Vec<u16>,
    pub channel_mode: ChannelMode,
    pub dither: DitherMode,
    pub remove_dc_offset: bool,
    pub trim_silence: bool,
    pub silence_threshold_db: f64,
    pub fade_ms: f64,
    pub normalize_mode: NormalizeMode,
    pub normalize_target_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiffProfile {
    pub canonical_pcm_only: bool,
    pub strip_extra_chunks: bool,
    pub preserve_smpl_loop: bool,
    pub preserve_cue_markers: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesystemProfile {
    pub ascii_only: bool,
    pub max_filename_len: usize,
    pub max_path_depth: usize,
    pub output_subdir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LimitsProfile {
    pub max_file_size_mb: u64,
    pub max_duration_secs: f64,
    pub total_ram_budget_mb: u64,
}

const BUILTIN_PROFILE_TOMLS: &[&str] = &[
    include_str!("../../../profiles/wav-441-16.toml"),
    include_str!("../../../profiles/ableton-library.toml"),
    include_str!("../../../profiles/archival-wav-24.toml"),
    include_str!("../../../profiles/roland-mc101.toml"),
    include_str!("../../../profiles/yamaha-dtx-m12.toml"),
    include_str!("../../../profiles/elektron-digitakt.toml"),
    include_str!("../../../profiles/roland-sp404mk2.toml"),
];

pub fn builtin_profiles() -> Vec<TargetProfile> {
    BUILTIN_PROFILE_TOMLS
        .iter()
        .filter_map(|raw| toml::from_str::<TargetProfile>(raw).ok())
        .collect()
}

pub fn load_profile_from_file(path: &Path) -> Result<TargetProfile> {
    let raw = std::fs::read_to_string(path)?;
    toml::from_str(&raw).map_err(|e| ToneloomError::Profile(format!("{}: {e}", path.display())))
}

pub fn resolve_profile(id_or_path: &str) -> Result<TargetProfile> {
    let p = Path::new(id_or_path);
    if p.exists() && p.is_file() {
        return load_profile_from_file(p);
    }
    builtin_profiles()
        .into_iter()
        .find(|prof| prof.id.eq_ignore_ascii_case(id_or_path))
        .ok_or_else(|| {
            ToneloomError::Profile(format!(
                "Unknown profile '{id_or_path}'. Use `toneloom profiles` to list available profiles."
            ))
        })
}

pub fn is_supported_audio_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "wav" | "flac" | "aif" | "aiff" | "mp3" | "ogg" | "m4a" | "caf"
            )
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditFinding {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub auto_fixable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileAuditReport {
    pub path: PathBuf,
    pub status: Severity,
    pub sample_rate: u32,
    pub bit_depth: Option<u16>,
    pub channels: usize,
    pub duration_secs: f64,
    pub peak_db: f64,
    pub integrated_lufs: f64,
    pub stereo_correlation: Option<f64>,
    pub estimated_output_bytes: u64,
    pub findings: Vec<AuditFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchAuditSummary {
    pub profile_id: String,
    pub profile_name: String,
    pub files: Vec<FileAuditReport>,
    pub pass_count: usize,
    pub warn_count: usize,
    pub fail_count: usize,
    pub total_estimated_bytes: u64,
    pub ram_budget_bytes: Option<u64>,
    pub ram_budget_exceeded: bool,
}

pub fn audit_file(path: &Path, profile: &TargetProfile) -> Result<FileAuditReport> {
    let buf = decode_audio(path)?;
    let analysis = analyze_buffer(&buf);
    let mut findings = Vec::new();

    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));

    if !is_wav {
        findings.push(AuditFinding {
            code: "NON_WAV_CONTAINER".into(),
            severity: Severity::Fail,
            message: "Source is not a WAV file and must be transcoded.".into(),
            auto_fixable: true,
        });
    } else if let Ok(riff) = inspect_wav(path) {
        if profile.riff.canonical_pcm_only && !riff.is_canonical_pcm {
            findings.push(AuditFinding {
                code: "NON_CANONICAL_PCM".into(),
                severity: Severity::Fail,
                message: format!(
                    "WAV header uses {} instead of canonical PCM (0x0001).",
                    riff.format_tag.label()
                ),
                auto_fixable: true,
            });
        }
        if profile.riff.strip_extra_chunks && !riff.extra_chunks.is_empty() {
            findings.push(AuditFinding {
                code: "EXTRA_RIFF_CHUNKS".into(),
                severity: Severity::Warn,
                message: format!(
                    "Contains extra RIFF chunks ({}) that can confuse hardware loaders.",
                    riff.extra_chunks.join(", ")
                ),
                auto_fixable: true,
            });
        }
    }

    if !profile.audio.allowed_sample_rates.is_empty()
        && !profile
            .audio
            .allowed_sample_rates
            .contains(&analysis.sample_rate)
    {
        findings.push(AuditFinding {
            code: "SAMPLE_RATE_MISMATCH".into(),
            severity: Severity::Fail,
            message: format!(
                "Sample rate is {} Hz; profile requires {:?} Hz.",
                analysis.sample_rate, profile.audio.allowed_sample_rates
            ),
            auto_fixable: true,
        });
    }

    if let Some(bd) = buf.source_bit_depth
        && !profile.audio.allowed_bit_depths.is_empty()
        && !profile.audio.allowed_bit_depths.contains(&bd)
    {
        findings.push(AuditFinding {
            code: "BIT_DEPTH_MISMATCH".into(),
            severity: Severity::Fail,
            message: format!(
                "Bit depth is {bd}-bit; profile requires {:?}-bit.",
                profile.audio.allowed_bit_depths
            ),
            auto_fixable: true,
        });
    }

    let wants_mono = matches!(
        profile.audio.channel_mode,
        ChannelMode::ForceMonoSum
            | ChannelMode::ForceMonoLeft
            | ChannelMode::ForceMonoRight
            | ChannelMode::MonoAutoSafe
    );
    if wants_mono && analysis.channels > 1 {
        let severity = if analysis.stereo_correlation.is_some_and(|r| r < 0.1) {
            Severity::Warn
        } else {
            Severity::Fail
        };
        let phase_note = if let Some(r) = analysis.stereo_correlation {
            if r < 0.1 {
                format!(" Phase correlation is low ({r:.2}); mono_auto_safe will pick one side to avoid cancellation.")
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        findings.push(AuditFinding {
            code: "CHANNEL_COUNT_MISMATCH".into(),
            severity,
            message: format!(
                "Source has {} channels; profile requires mono.{phase_note}",
                analysis.channels
            ),
            auto_fixable: true,
        });
    }

    if analysis.peak_db > -0.1 {
        findings.push(AuditFinding {
            code: "CLIPPING_RISK".into(),
            severity: Severity::Warn,
            message: format!("Peak level is {:.2} dBFS (near/at digital clipping).", analysis.peak_db),
            auto_fixable: true,
        });
    }

    if analysis.dc_offset > 0.01 {
        findings.push(AuditFinding {
            code: "DC_OFFSET".into(),
            severity: Severity::Warn,
            message: format!("Detected DC offset ({:.4}).", analysis.dc_offset),
            auto_fixable: true,
        });
    }

    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if profile.filesystem.ascii_only && !name.is_ascii() {
            findings.push(AuditFinding {
                code: "NON_ASCII_FILENAME".into(),
                severity: Severity::Fail,
                message: format!("Filename '{name}' contains non-ASCII characters."),
                auto_fixable: true,
            });
        }
        if profile.filesystem.max_filename_len > 0 && name.len() > profile.filesystem.max_filename_len
        {
            findings.push(AuditFinding {
                code: "FILENAME_TOO_LONG".into(),
                severity: Severity::Warn,
                message: format!(
                    "Filename length ({}) exceeds profile limit ({}).",
                    name.len(),
                    profile.filesystem.max_filename_len
                ),
                auto_fixable: true,
            });
        }
    }

    if profile.limits.max_duration_secs > 0.0
        && analysis.duration_secs > profile.limits.max_duration_secs
    {
        findings.push(AuditFinding {
            code: "DURATION_EXCEEDED".into(),
            severity: Severity::Fail,
            message: format!(
                "Duration ({:.2}s) exceeds device limit ({:.2}s).",
                analysis.duration_secs, profile.limits.max_duration_secs
            ),
            auto_fixable: false,
        });
    }

    let out_channels = if wants_mono { 1 } else { analysis.channels.max(1) };
    let est_frames = (analysis.duration_secs * f64::from(profile.audio.target_sample_rate)).ceil() as u64;
    let estimated_output_bytes =
        44 + est_frames * (out_channels as u64) * u64::from(profile.audio.bit_depth / 8);

    if profile.limits.max_file_size_mb > 0
        && estimated_output_bytes > profile.limits.max_file_size_mb * 1024 * 1024
    {
        findings.push(AuditFinding {
            code: "FILE_SIZE_EXCEEDED".into(),
            severity: Severity::Fail,
            message: format!(
                "Estimated output size ({:.2} MB) exceeds device limit ({} MB).",
                estimated_output_bytes as f64 / (1024.0 * 1024.0),
                profile.limits.max_file_size_mb
            ),
            auto_fixable: false,
        });
    }

    let status = findings
        .iter()
        .map(|f| f.severity)
        .max()
        .unwrap_or(Severity::Pass);

    Ok(FileAuditReport {
        path: path.to_path_buf(),
        status,
        sample_rate: analysis.sample_rate,
        bit_depth: buf.source_bit_depth,
        channels: analysis.channels,
        duration_secs: analysis.duration_secs,
        peak_db: analysis.peak_db,
        integrated_lufs: analysis.integrated_lufs,
        stereo_correlation: analysis.stereo_correlation,
        estimated_output_bytes,
        findings,
    })
}

pub fn collect_audio_files(input: &Path) -> Vec<PathBuf> {
    if input.is_file() {
        return if is_supported_audio_ext(input) {
            vec![input.to_path_buf()]
        } else {
            Vec::new()
        };
    }
    WalkDir::new(input)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && is_supported_audio_ext(e.path()))
        .map(|e| e.into_path())
        .collect()
}

pub fn audit_path(input: &Path, profile: &TargetProfile) -> BatchAuditSummary {
    let paths = collect_audio_files(input);
    let files: Vec<FileAuditReport> = paths
        .par_iter()
        .filter_map(|p| audit_file(p, profile).ok())
        .collect();

    let mut pass_count = 0;
    let mut warn_count = 0;
    let mut fail_count = 0;
    let mut total_estimated_bytes = 0u64;

    for f in &files {
        total_estimated_bytes += f.estimated_output_bytes;
        match f.status {
            Severity::Pass => pass_count += 1,
            Severity::Warn => warn_count += 1,
            Severity::Fail => fail_count += 1,
        }
    }

    let ram_budget_bytes = if profile.limits.total_ram_budget_mb > 0 {
        Some(profile.limits.total_ram_budget_mb * 1024 * 1024)
    } else {
        None
    };
    let ram_budget_exceeded = ram_budget_bytes.is_some_and(|b| total_estimated_bytes > b);

    BatchAuditSummary {
        profile_id: profile.id.clone(),
        profile_name: profile.name.clone(),
        files,
        pass_count,
        warn_count,
        fail_count,
        total_estimated_bytes,
        ram_budget_bytes,
        ram_budget_exceeded,
    }
}

pub fn sanitize_filename(stem: &str, ascii_only: bool, max_len: usize) -> String {
    let mut out = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ascii_only {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == ' ' {
                out.push(ch);
            } else {
                out.push('_');
            }
        } else if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    let base = if trimmed.is_empty() {
        "sample".to_string()
    } else {
        trimmed.to_string()
    };
    // Reserve 4 bytes for ".wav"
    let stem_budget = max_len.saturating_sub(4).max(8);
    if base.len() > stem_budget {
        base.chars().take(stem_budget).collect()
    } else {
        base
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversionResult {
    pub input: PathBuf,
    pub output: PathBuf,
    pub before: AudioAnalysis,
    pub after: AudioAnalysis,
    pub trimmed_frames: (usize, usize),
    pub phase_cancel_avoided: bool,
    pub output_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ConvertOverrides {
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u16>,
    pub channel_mode: Option<ChannelMode>,
    pub dither: Option<DitherMode>,
    pub trim_silence: Option<bool>,
    pub normalize_mode: Option<NormalizeMode>,
    pub normalize_target_db: Option<f64>,
}

pub fn convert_file(
    input: &Path,
    output: &Path,
    profile: &TargetProfile,
    overrides: &ConvertOverrides,
) -> Result<ConversionResult> {
    let mut buf = decode_audio(input)?;
    let before = analyze_buffer(&buf);

    let target_sr = overrides.sample_rate.unwrap_or(profile.audio.target_sample_rate);
    let bit_depth = overrides.bit_depth.unwrap_or(profile.audio.bit_depth);
    let channel_mode = overrides.channel_mode.unwrap_or(profile.audio.channel_mode);
    let dither = overrides.dither.unwrap_or(profile.audio.dither);
    let trim = overrides.trim_silence.unwrap_or(profile.audio.trim_silence);
    let norm_mode = overrides.normalize_mode.unwrap_or(profile.audio.normalize_mode);
    let norm_target = overrides
        .normalize_target_db
        .unwrap_or(profile.audio.normalize_target_db);

    if profile.audio.remove_dc_offset {
        remove_dc_offset(&mut buf);
    }

    let trimmed_frames = if trim {
        trim_silence_zero_crossing(
            &mut buf,
            profile.audio.silence_threshold_db,
            profile.audio.fade_ms,
        )
    } else {
        (0, 0)
    };

    if profile.audio.remove_dc_offset {
        remove_residual_dc_mean(&mut buf);
    }

    let fold_report = fold_channels(&mut buf, channel_mode);
    resample(&mut buf, target_sr)?;
    normalize(&mut buf, norm_mode, norm_target, -0.1);

    let after = analyze_buffer(&buf);
    let write_opts = WavWriteOptions {
        sample_rate: target_sr,
        bit_depth,
        dither,
        smpl: if profile.riff.preserve_smpl_loop {
            buf.smpl.clone()
        } else {
            None
        },
        cues: if profile.riff.preserve_cue_markers {
            buf.cues.clone()
        } else {
            Vec::new()
        },
    };
    write_canonical_pcm_wav(output, &buf.channels, &write_opts)?;
    let output_bytes = std::fs::metadata(output)?.len();

    Ok(ConversionResult {
        input: input.to_path_buf(),
        output: output.to_path_buf(),
        before,
        after,
        trimmed_frames,
        phase_cancel_avoided: fold_report.phase_cancel_avoided,
        output_bytes,
    })
}

pub fn build_output_path(
    input_root: &Path,
    file: &Path,
    output_root: &Path,
    profile: &TargetProfile,
) -> PathBuf {
    let base_out = if profile.filesystem.output_subdir.is_empty() {
        output_root.to_path_buf()
    } else {
        output_root.join(&profile.filesystem.output_subdir)
    };

    let rel = if input_root.is_dir() {
        file.strip_prefix(input_root).unwrap_or(file)
    } else {
        Path::new(file.file_name().unwrap_or_default())
    };

    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sample");
    let clean_stem = sanitize_filename(
        stem,
        profile.filesystem.ascii_only,
        profile.filesystem.max_filename_len,
    );
    let clean_name = format!("{clean_stem}.wav");

    let mut target = base_out;
    if let Some(parent) = rel.parent() {
        let mut depth = 0usize;
        for comp in parent.components() {
            if profile.filesystem.max_path_depth > 0 && depth >= profile.filesystem.max_path_depth {
                break;
            }
            if let std::path::Component::Normal(seg) = comp {
                let seg_str = seg.to_string_lossy();
                let clean_seg = if profile.filesystem.ascii_only {
                    sanitize_filename(&seg_str, true, 48)
                } else {
                    seg_str.to_string()
                };
                target.push(clean_seg);
                depth += 1;
            }
        }
    }
    target.push(clean_name);
    target
}

pub fn convert_batch(
    input: &Path,
    output_root: &Path,
    profile: &TargetProfile,
    overrides: &ConvertOverrides,
) -> Vec<Result<ConversionResult>> {
    let files = collect_audio_files(input);
    files
        .par_iter()
        .map(|file| {
            let out_path = build_output_path(input, file, output_root, profile);
            convert_file(file, &out_path, profile, overrides)
        })
        .collect()
}
