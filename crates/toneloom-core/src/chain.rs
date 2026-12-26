//! Sample-chain / kit-sheet builder for hardware samplers and Ableton Simpler Slicing Mode.
//!
//! Packs multiple audio samples into a single canonical PCM WAV with exact RIFF `cue `
//! slice markers (and optional evenly-spaced fixed grid padding + `.sfz` offset mapping).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::dsp::{
    decode_audio, fold_channels, normalize, remove_dc_offset, resample, trim_silence_zero_crossing,
};
use crate::error::{Result, ToneloomError};
use crate::profiles::TargetProfile;
use crate::riff::{CuePoint, WavWriteOptions, write_canonical_pcm_wav};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChainLayout {
    /// Concatenate slices tightly (with optional short silence gap) and write `cue ` markers.
    TightWithCues,
    /// Pad every slice to the longest slice length so fixed-grid slicers (Digitakt, etc.)
    /// align cleanly on evenly spaced boundaries (also writes `cue ` markers).
    EvenGrid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainSliceInfo {
    pub index: usize,
    pub name: String,
    pub source: PathBuf,
    pub start_frame: u32,
    pub end_frame: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SampleChainReport {
    pub output_wav: PathBuf,
    pub sfz_path: Option<PathBuf>,
    pub sample_rate: u32,
    pub bit_depth: u16,
    pub channels: usize,
    pub total_frames: usize,
    pub duration_secs: f64,
    pub layout: ChainLayout,
    pub slices: Vec<ChainSliceInfo>,
}

pub fn build_sample_chain(
    sample_files: &[PathBuf],
    output_wav: &Path,
    profile: &TargetProfile,
    layout: ChainLayout,
    gap_ms: f64,
    pad_to_slot_count: Option<usize>,
    write_sfz: bool,
) -> Result<SampleChainReport> {
    if sample_files.is_empty() {
        return Err(ToneloomError::InvalidInput(
            "Cannot build sample chain from zero files".into(),
        ));
    }

    let target_sr = profile.audio.target_sample_rate;
    let mut processed = Vec::with_capacity(sample_files.len());
    let mut max_channels = 1usize;

    for path in sample_files {
        let mut buf = decode_audio(path)?;
        if profile.audio.remove_dc_offset {
            remove_dc_offset(&mut buf);
        }
        if profile.audio.trim_silence {
            trim_silence_zero_crossing(
                &mut buf,
                profile.audio.silence_threshold_db,
                profile.audio.fade_ms,
            );
        }
        fold_channels(&mut buf, profile.audio.channel_mode);
        resample(&mut buf, target_sr)?;
        normalize(
            &mut buf,
            profile.audio.normalize_mode,
            profile.audio.normalize_target_db,
            -0.1,
        );
        max_channels = max_channels.max(buf.num_channels());
        processed.push((path.clone(), buf));
    }

    // Harmonize channel count (upmix mono to stereo if chain is stereo)
    for (_, buf) in &mut processed {
        while buf.channels.len() < max_channels {
            let dup = buf.channels[0].clone();
            buf.channels.push(dup);
        }
        buf.channels.truncate(max_channels);
    }

    let gap_frames = ((gap_ms.max(0.0) / 1000.0) * f64::from(target_sr)).round() as usize;
    let longest = processed
        .iter()
        .map(|(_, b)| b.num_frames())
        .max()
        .unwrap_or(1)
        .max(1);

    let mut out_channels: Vec<Vec<f64>> = vec![Vec::new(); max_channels];
    let mut cues = Vec::with_capacity(processed.len());
    let mut slices = Vec::with_capacity(processed.len());

    let slot_frames = match layout {
        ChainLayout::TightWithCues => 0,
        ChainLayout::EvenGrid => longest + gap_frames,
    };

    for (idx, (src, buf)) in processed.iter().enumerate() {
        let start_frame = out_channels[0].len() as u32;
        let len = buf.num_frames();
        for (c, out_ch) in out_channels.iter_mut().enumerate() {
            out_ch.extend_from_slice(&buf.channels[c]);
        }
        let end_frame = (out_channels[0].len().saturating_sub(1)) as u32;

        let pad = match layout {
            ChainLayout::TightWithCues => gap_frames,
            ChainLayout::EvenGrid => slot_frames.saturating_sub(len),
        };
        if pad > 0 {
            for out_ch in &mut out_channels {
                out_ch.resize(out_ch.len() + pad, 0.0);
            }
        }

        cues.push(CuePoint {
            id: (idx as u32) + 1,
            position: start_frame,
            chunk_id: *b"data",
            chunk_start: 0,
            block_start: 0,
            sample_offset: start_frame,
        });

        let name = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("slice")
            .to_string();
        slices.push(ChainSliceInfo {
            index: idx,
            name,
            source: src.clone(),
            start_frame,
            end_frame,
        });
    }

    // If EvenGrid + pad_to_slot_count requested (e.g. 16 / 32 / 64 slots), append silent tail slots.
    if layout == ChainLayout::EvenGrid
        && let Some(target_slots) = pad_to_slot_count
        && target_slots > processed.len()
    {
        let extra_frames = (target_slots - processed.len()) * slot_frames;
        for out_ch in &mut out_channels {
            out_ch.resize(out_ch.len() + extra_frames, 0.0);
        }
    }

    let total_frames = out_channels[0].len();
    write_canonical_pcm_wav(
        output_wav,
        &out_channels,
        &WavWriteOptions {
            sample_rate: target_sr,
            bit_depth: profile.audio.bit_depth,
            dither: profile.audio.dither,
            smpl: None,
            cues,
        },
    )?;

    let sfz_path = if write_sfz {
        let sfz_file = output_wav.with_extension("sfz");
        let wav_name = output_wav
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let mut content = format!("// Toneloom Sample Chain ({} slices)\n<global>\n\n", slices.len());
        for s in &slices {
            let key = 36u32.saturating_add(s.index as u32).min(127);
            content.push_str(&format!(
                "<region> // {}\nsample={wav_name}\nkey={key}\noffset={}\nend={}\n\n",
                s.name, s.start_frame, s.end_frame
            ));
        }
        std::fs::write(&sfz_file, content)?;
        Some(sfz_file)
    } else {
        None
    };

    Ok(SampleChainReport {
        output_wav: output_wav.to_path_buf(),
        sfz_path,
        sample_rate: target_sr,
        bit_depth: profile.audio.bit_depth,
        channels: max_channels,
        total_frames,
        duration_secs: total_frames as f64 / f64::from(target_sr.max(1)),
        layout,
        slices,
    })
}
