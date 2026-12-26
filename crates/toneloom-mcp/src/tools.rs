//! MCP tool definitions and handlers wrapping `toneloom-core`.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use serde::Serialize;
use serde_json::{Value, json};
use toneloom_core::catalog::{AssetFilter, AssetKind, AssetRecord, Catalog};
use toneloom_core::chain::{ChainLayout, build_sample_chain};
use toneloom_core::collate::{CollateConfig, execute_collation, plan_collation};
use toneloom_core::dsp::{
    AudioRole, ChannelMode, NormalizeMode, SoundCharacter, analyze_buffer, decode_audio,
};
use toneloom_core::formats::ableton::{
    build_ableton_drum_rack, build_ableton_drum_rack_from_files, decompose_ableton_to_sheets,
    export_ableton_midi, export_ableton_samples, inspect_ableton_file, inspect_ableton_midi_clips,
};
use toneloom_core::formats::midi::{MidiRole, inspect_midi};
use toneloom_core::formats::sf2::{extract_sf2, inspect_sf2};
use toneloom_core::formats::sfz::{bundle_sfz, inspect_sfz};
use toneloom_core::notation::{
    QuantizeOptions, SheetFormat, export_score, score_from_midi_file,
};
use toneloom_core::profiles::{
    ConvertOverrides, audit_path, builtin_profiles, collect_audio_files, convert_batch,
    resolve_profile,
};
use toneloom_core::riff::{DitherMode, inspect_wav};

use crate::protocol::ServerContext;

/// Compact agent-friendly view of an `AssetRecord` (omits raw waveform plot arrays
/// so tool responses stay concise and token-efficient).
#[derive(Debug, Serialize)]
struct CompactAsset {
    path: PathBuf,
    filename: String,
    extension: String,
    kind: AssetKind,
    file_size: u64,
    sample_rate: Option<u32>,
    bit_depth: Option<u16>,
    channels: Option<usize>,
    duration_secs: Option<f64>,
    peak_db: Option<f64>,
    integrated_lufs: Option<f64>,
    stereo_correlation: Option<f64>,
    estimated_note: Option<String>,
    audio_role: Option<AudioRole>,
    sound_character: Option<SoundCharacter>,
    midi_bpm: Option<f64>,
    midi_tracks: Option<usize>,
    midi_has_drums: Option<bool>,
    midi_role: Option<MidiRole>,
    midi_key: Option<String>,
}

impl From<AssetRecord> for CompactAsset {
    fn from(a: AssetRecord) -> Self {
        Self {
            path: a.path,
            filename: a.filename,
            extension: a.extension,
            kind: a.kind,
            file_size: a.file_size,
            sample_rate: a.sample_rate,
            bit_depth: a.bit_depth,
            channels: a.channels,
            duration_secs: a.duration_secs,
            peak_db: a.peak_db,
            integrated_lufs: a.integrated_lufs,
            stereo_correlation: a.stereo_correlation,
            estimated_note: a.estimated_note,
            audio_role: a.audio_role,
            sound_character: a.sound_character,
            midi_bpm: a.midi_bpm,
            midi_tracks: a.midi_tracks,
            midi_has_drums: a.midi_has_drums,
            midi_role: a.midi_role,
            midi_key: a.midi_key,
        }
    }
}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_profiles",
            "description": "List all built-in Toneloom target profiles (software DAW/archival & hardware samplers) with their audio, RIFF, filename, and RAM specifications.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "inspect_audio",
            "description": "Run deep pure-Rust DSP and RIFF/WAV analysis on a single audio file (sample rate, bit depth, channels, peak dBFS, RMS, integrated LUFS, DC offset, stereo phase correlation, YIN pitch/note, spectral centroid, role/character, acoustic fingerprint, and RIFF/smpl/cue chunk metadata).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or relative path to an audio file (WAV, FLAC, AIFF, MP3, OGG, ALAC)." }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "audit_audio",
            "description": "Preflight compatibility linter: audit an audio file or directory against a target profile (checks sample rate, bit depth, canonical PCM vs EXTENSIBLE headers, extra RIFF chunks, stereo phase cancellation, clipping, DC offset, ASCII filename limits, and total device RAM budget).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Input audio file or folder." },
                    "profile": { "type": "string", "description": "Target profile ID (e.g. 'wav-441-16', 'ableton-library', 'roland-mc101', 'yamaha-dtx-m12', 'elektron-digitakt', 'roland-sp404mk2') or path to a custom .toml profile.", "default": "wav-441-16" }
                },
                "required": ["input"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "convert_audio",
            "description": "Batch-convert an audio file or directory to clean canonical PCM WAV using pure-Rust mastering DSP (band-limited sinc resampling, DC blocking, zero-crossing auto-trim, phase-safe mono folding, peak/LUFS normalization, TPDF dithering, and smpl loop preservation).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Input audio file or folder." },
                    "out": { "type": "string", "description": "Destination directory for converted WAV files." },
                    "profile": { "type": "string", "description": "Target profile ID or custom .toml path.", "default": "wav-441-16" },
                    "sample_rate": { "type": "integer", "description": "Optional target sample rate override in Hz." },
                    "bit_depth": { "type": "integer", "enum": [16, 24], "description": "Optional PCM bit depth override (16 or 24)." },
                    "channel_mode": { "type": "string", "enum": ["preserve", "force_mono_sum", "force_mono_left", "force_mono_right", "mono_auto_safe"] },
                    "dither": { "type": "string", "enum": ["none", "tpdf", "tpdf_noise_shaped"] },
                    "trim_silence": { "type": "boolean" },
                    "normalize_mode": { "type": "string", "enum": ["none", "peak", "lufs"] },
                    "normalize_target_db": { "type": "number" }
                },
                "required": ["input", "out"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "scan_library",
            "description": "Recursively scan one or more scattered folders/drives into a SQLite Toneloom catalog, indexing Audio, MIDI, SF2/SF3, SFZ, and Ableton (.als/.adg/.adv/.alc) assets with local DSP analysis and transcode-resilient audio-content fingerprints.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roots": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "description": "List of folder or drive paths to scan."
                    },
                    "db_path": { "type": "string", "description": "Optional path to SQLite catalog DB (defaults to server default)." }
                },
                "required": ["roots"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "catalog_stats",
            "description": "Return summary statistics for a Toneloom SQLite catalog: total assets, total size, breakdown by asset kind, duplicate group count, and reclaimable bytes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "db_path": { "type": "string", "description": "Optional path to SQLite catalog DB." }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "search_library",
            "description": "Search and filter indexed assets in a Toneloom catalog by substring, asset kind, audio role (one_shot/loop/stem/long_form), sound character (percussive/tonal/noise_or_fx), musical pitch/note, duration range, or duplicates-only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "db_path": { "type": "string", "description": "Optional path to SQLite catalog DB." },
                    "query": { "type": "string", "description": "Case-insensitive substring matched against filename, path, and estimated note." },
                    "kind": { "type": "string", "enum": ["audio", "midi", "sf2", "sfz", "ableton_set", "ableton_rack", "ableton_preset", "ableton_clip"] },
                    "audio_role": { "type": "string", "enum": ["one_shot", "loop", "stem", "long_form"] },
                    "sound_character": { "type": "string", "enum": ["percussive", "tonal", "noise_or_fx"] },
                    "midi_role": { "type": "string", "enum": ["drums", "bass", "chords", "melody", "multi_track"] },
                    "min_bpm": { "type": "number", "description": "Minimum MIDI BPM filter." },
                    "max_bpm": { "type": "number", "description": "Maximum MIDI BPM filter." },
                    "note": { "type": "string", "description": "Audio pitch or MIDI key prefix filter, e.g. 'C', 'F#', 'A4', 'C major'." },
                    "min_duration_secs": { "type": "number" },
                    "max_duration_secs": { "type": "number" },
                    "only_duplicates": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "default": 50, "minimum": 1, "maximum": 500 }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "find_duplicates",
            "description": "List all duplicate groups detected across scanned folders (matching both exact file hashes and transcode-resilient decoded-PCM fingerprints), ranked with the highest-quality master first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "db_path": { "type": "string", "description": "Optional path to SQLite catalog DB." },
                    "limit": { "type": "integer", "default": 50, "minimum": 1, "maximum": 500 }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "plan_collation",
            "description": "Dry-run collation planner: computes how cataloged assets will be deduplicated and organized onto a destination hard drive without writing any files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dest": { "type": "string", "description": "Destination folder on the target drive." },
                    "db_path": { "type": "string", "description": "Optional path to SQLite catalog DB." },
                    "deduplicate": { "type": "boolean", "default": true },
                    "organize_by_taxonomy": { "type": "boolean", "default": true },
                    "bundle_sfz": { "type": "boolean", "default": true, "description": "Auto-bundle .sfz instruments with their referenced samples into self-contained subfolders." },
                    "profile": { "type": "string", "description": "Optional target profile ID to master-convert audio files during collation instead of verbatim copying." }
                },
                "required": ["dest"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "execute_collation",
            "description": "Execute a non-destructive copy-first collation from the Toneloom catalog onto a destination drive, writing toneloom-manifest.json. Never deletes or modifies source files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dest": { "type": "string", "description": "Destination folder on the target drive." },
                    "db_path": { "type": "string", "description": "Optional path to SQLite catalog DB." },
                    "deduplicate": { "type": "boolean", "default": true },
                    "organize_by_taxonomy": { "type": "boolean", "default": true },
                    "bundle_sfz": { "type": "boolean", "default": true, "description": "Auto-bundle .sfz instruments with their referenced samples into self-contained subfolders." },
                    "profile": { "type": "string", "description": "Optional target profile ID to master-convert audio during collation." }
                },
                "required": ["dest"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false }
        }),
        json!({
            "name": "inspect_or_extract_sf2",
            "description": "Inspect a SoundFont (.sf2) bank (presets, instruments, samples, 24-bit sm24 support) and optionally extract all samples to clean canonical WAVs with preserved smpl loop points and optional .sfz mapping.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Path to .sf2 file." },
                    "out": { "type": "string", "description": "Optional output directory. Omit to inspect only." },
                    "write_sfz": { "type": "boolean", "default": true }
                },
                "required": ["input"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "inspect_or_bundle_sfz",
            "description": "Audit an .sfz instrument for missing sample references, or bundle all referenced samples into a clean self-contained folder (optionally converting samples via a target profile).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Path to .sfz file." },
                    "out": { "type": "string", "description": "Optional output directory for bundling. Omit to inspect/audit only." },
                    "profile": { "type": "string", "description": "Optional target profile ID to convert bundled samples." }
                },
                "required": ["input"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "ableton_inspect_or_export",
            "description": "Decode installed Ableton Live assets (.als, .adg, .adv, .alc, or a directory containing them) to inspect sample references & Drum Rack pad mappings, and optionally harvest/export all referenced samples to clean WAVs (+ optional .sfz).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Path to an Ableton .als/.adg/.adv/.alc file or directory." },
                    "out": { "type": "string", "description": "Optional output directory to export harvested samples. Omit to inspect a single file only." },
                    "library_roots": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional Ableton User Library / Factory Packs paths for resolving relative sample references."
                    },
                    "profile": { "type": "string", "description": "Optional target profile ID to convert exported samples." },
                    "write_sfz": { "type": "boolean", "default": false }
                },
                "required": ["input"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "ableton_build_drum_rack",
            "description": "Generate a ready-to-load Ableton Live Drum Rack (.adg) from either an input directory of samples OR an explicit ordered list of curated sample file paths (up to 128 pads).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input_dir": { "type": "string", "description": "Folder of audio samples (mutually exclusive with sample_paths)." },
                    "sample_paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Explicit ordered list of audio sample file paths to place on pads (mutually exclusive with input_dir)."
                    },
                    "output_adg": { "type": "string", "description": "Destination .adg file path." },
                    "rack_name": { "type": "string", "default": "Toneloom Kit" },
                    "start_midi_note": { "type": "integer", "default": 36, "minimum": 0, "maximum": 127 }
                },
                "required": ["output_adg"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "inspect_midi",
            "description": "Inspect a Standard MIDI File (.mid/.midi): extracts BPM, tracks, bars, note count, polyphony, musical role (drums/bass/chords/melody/multi_track), estimated major/minor key, and musical-content BLAKE3 fingerprint.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .mid / .midi file." }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "ableton_export_midi",
            "description": "Inspect or extract MIDI clips from Ableton Live Sets (.als) or Live Clips (.alc) and convert them to clean Standard MIDI Files (.mid).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Path to an Ableton .als/.alc file or directory." },
                    "out": { "type": "string", "description": "Optional output directory to write .mid files. Omit to inspect MIDI clips in a single file only." }
                },
                "required": ["input"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "build_sample_chain",
            "description": "Pack a directory or explicit curated list of audio samples into a single canonical WAV sample chain with RIFF cue slice markers (tight or evenly-spaced grid for Digitakt/Octatrack/Ableton Simpler Slicing Mode) plus optional .sfz offset mapping.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input_dir": { "type": "string", "description": "Folder of audio samples (mutually exclusive with sample_paths)." },
                    "sample_paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Explicit ordered list of audio sample paths (mutually exclusive with input_dir)."
                    },
                    "output_wav": { "type": "string", "description": "Destination .wav file path." },
                    "profile": { "type": "string", "default": "wav-441-16" },
                    "layout": { "type": "string", "enum": ["tight_with_cues", "even_grid"], "default": "tight_with_cues" },
                    "gap_ms": { "type": "number", "default": 5.0 },
                    "pad_to_slot_count": { "type": "integer", "description": "Optional slot count padding for even_grid (e.g. 16, 32, 64)." },
                    "write_sfz": { "type": "boolean", "default": true }
                },
                "required": ["output_wav"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "midi_to_sheet_music",
            "description": "Convert any Standard MIDI File (.mid/.midi) into sheet music in MusicXML 4.0 (.musicxml), LilyPond (.ly), ABC notation (.abc), pure-Rust vector SVG (.svg), and/or PDF/PNG. Handles key-aware enharmonic spelling, grid quantization, chord grouping, barline ties, rests, and automatic treble/bass/percussion clefs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Path to .mid / .midi file." },
                    "out": { "type": "string", "description": "Output directory for generated sheet music files." },
                    "formats": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["musicxml", "ly", "abc", "svg", "pdf", "png"] },
                        "default": ["musicxml", "ly", "abc", "svg", "pdf"],
                        "description": "Sheet music formats to generate."
                    },
                    "quantize_subdivision": { "type": "integer", "enum": [8, 16], "default": 16 },
                    "max_measures": { "type": "integer", "minimum": 1, "description": "Optional measure cap for compact previews." },
                    "title": { "type": "string", "description": "Optional score title override." },
                    "include_abc_preview": { "type": "boolean", "default": true, "description": "Include inline ABC notation in the tool response so the agent can read the music." }
                },
                "required": ["input", "out"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
        json!({
            "name": "ableton_to_sheet_music",
            "description": "Decompose an Ableton Live Set (.als) or Live Clip (.alc) into a series of corresponding sheet music files: a combined multi-part conductor score plus individual per-track (or per-clip) sheet music parts in MusicXML, LilyPond, ABC, SVG, PDF, and/or PNG.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string", "description": "Path to Ableton .als or .alc file." },
                    "out": { "type": "string", "description": "Output directory for the decomposed sheet music series." },
                    "formats": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["musicxml", "ly", "abc", "svg", "pdf", "png"] },
                        "default": ["musicxml", "ly", "abc", "svg", "pdf"]
                    },
                    "quantize_subdivision": { "type": "integer", "enum": [8, 16], "default": 16 },
                    "max_measures": { "type": "integer", "minimum": 1 },
                    "include_full_score": { "type": "boolean", "default": true },
                    "split_by_clip": { "type": "boolean", "default": false, "description": "Emit one sheet per MIDI clip instead of grouping clips per track." }
                },
                "required": ["input", "out"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true }
        }),
    ]
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("Missing required string argument '{key}'"))
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn db_path_from_args(args: &Value, ctx: &ServerContext) -> PathBuf {
    opt_str(args, "db_path")
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.default_db.clone())
}

fn parse_channel_mode(s: &str) -> Result<ChannelMode> {
    match s {
        "preserve" => Ok(ChannelMode::Preserve),
        "force_mono_sum" => Ok(ChannelMode::ForceMonoSum),
        "force_mono_left" => Ok(ChannelMode::ForceMonoLeft),
        "force_mono_right" => Ok(ChannelMode::ForceMonoRight),
        "mono_auto_safe" => Ok(ChannelMode::MonoAutoSafe),
        other => Err(anyhow!("Invalid channel_mode '{other}'")),
    }
}

fn parse_dither(s: &str) -> Result<DitherMode> {
    match s {
        "none" => Ok(DitherMode::None),
        "tpdf" => Ok(DitherMode::Tpdf),
        "tpdf_noise_shaped" => Ok(DitherMode::TpdfNoiseShaped),
        other => Err(anyhow!("Invalid dither '{other}'")),
    }
}

fn parse_norm(s: &str) -> Result<NormalizeMode> {
    match s {
        "none" => Ok(NormalizeMode::None),
        "peak" => Ok(NormalizeMode::Peak),
        "lufs" => Ok(NormalizeMode::Lufs),
        other => Err(anyhow!("Invalid normalize_mode '{other}'")),
    }
}

fn parse_asset_kind(s: &str) -> Result<AssetKind> {
    match s {
        "audio" => Ok(AssetKind::Audio),
        "midi" => Ok(AssetKind::Midi),
        "sf2" => Ok(AssetKind::Sf2),
        "sfz" => Ok(AssetKind::Sfz),
        "ableton_set" => Ok(AssetKind::AbletonSet),
        "ableton_rack" => Ok(AssetKind::AbletonRack),
        "ableton_preset" => Ok(AssetKind::AbletonPreset),
        "ableton_clip" => Ok(AssetKind::AbletonClip),
        other => Err(anyhow!("Invalid asset kind '{other}'")),
    }
}

fn parse_role(s: &str) -> Result<AudioRole> {
    match s {
        "one_shot" => Ok(AudioRole::OneShot),
        "loop" => Ok(AudioRole::Loop),
        "stem" => Ok(AudioRole::Stem),
        "long_form" => Ok(AudioRole::LongForm),
        other => Err(anyhow!("Invalid audio_role '{other}'")),
    }
}

fn parse_character(s: &str) -> Result<SoundCharacter> {
    match s {
        "percussive" => Ok(SoundCharacter::Percussive),
        "tonal" => Ok(SoundCharacter::Tonal),
        "noise_or_fx" => Ok(SoundCharacter::NoiseOrFx),
        other => Err(anyhow!("Invalid sound_character '{other}'")),
    }
}

fn parse_midi_role(s: &str) -> Result<MidiRole> {
    MidiRole::from_db(s).ok_or_else(|| anyhow!("Invalid midi_role '{s}'"))
}

fn parse_sheet_formats(args: &Value) -> Result<Vec<SheetFormat>> {
    if let Some(arr) = args.get("formats").and_then(Value::as_array) {
        let mut out = Vec::new();
        for v in arr {
            if let Some(s) = v.as_str() {
                out.push(SheetFormat::parse_str(s)?);
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    Ok(vec![
        SheetFormat::MusicXml,
        SheetFormat::LilyPond,
        SheetFormat::Abc,
        SheetFormat::Svg,
        SheetFormat::Pdf,
    ])
}

pub fn dispatch_tool(name: &str, args: Value, ctx: &ServerContext) -> Result<Value> {
    match name {
        "list_profiles" => Ok(serde_json::to_value(builtin_profiles())?),

        "inspect_audio" => {
            let path = Path::new(req_str(&args, "path")?);
            let buf = decode_audio(path)?;
            let mut analysis = analyze_buffer(&buf);
            analysis.waveform_peaks.clear();
            let riff = inspect_wav(path).ok();
            Ok(json!({
                "path": path,
                "source_bit_depth": buf.source_bit_depth,
                "analysis": analysis,
                "riff": riff
            }))
        }

        "audit_audio" => {
            let input = Path::new(req_str(&args, "input")?);
            let prof_id = opt_str(&args, "profile").unwrap_or("wav-441-16");
            let profile = resolve_profile(prof_id)?;
            let summary = audit_path(input, &profile);
            Ok(serde_json::to_value(summary)?)
        }

        "convert_audio" => {
            let input = Path::new(req_str(&args, "input")?);
            let out = Path::new(req_str(&args, "out")?);
            let prof_id = opt_str(&args, "profile").unwrap_or("wav-441-16");
            let profile = resolve_profile(prof_id)?;

            let overrides = ConvertOverrides {
                sample_rate: args
                    .get("sample_rate")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32),
                bit_depth: args
                    .get("bit_depth")
                    .and_then(Value::as_u64)
                    .map(|v| v as u16),
                channel_mode: opt_str(&args, "channel_mode")
                    .map(parse_channel_mode)
                    .transpose()?,
                dither: opt_str(&args, "dither").map(parse_dither).transpose()?,
                trim_silence: args.get("trim_silence").and_then(Value::as_bool),
                normalize_mode: opt_str(&args, "normalize_mode")
                    .map(parse_norm)
                    .transpose()?,
                normalize_target_db: args.get("normalize_target_db").and_then(Value::as_f64),
            };

            let results = convert_batch(input, out, &profile, &overrides);
            let mut converted = Vec::new();
            let mut errors = Vec::new();
            for r in results {
                match r {
                    Ok(c) => converted.push(json!({
                        "input": c.input,
                        "output": c.output,
                        "before_sr": c.before.sample_rate,
                        "before_channels": c.before.channels,
                        "after_sr": c.after.sample_rate,
                        "after_channels": c.after.channels,
                        "after_lufs": c.after.integrated_lufs,
                        "after_peak_db": c.after.peak_db,
                        "trimmed_frames": c.trimmed_frames,
                        "phase_cancel_avoided": c.phase_cancel_avoided,
                        "output_bytes": c.output_bytes
                    })),
                    Err(e) => errors.push(e.to_string()),
                }
            }
            Ok(json!({
                "profile": profile.id,
                "converted_count": converted.len(),
                "error_count": errors.len(),
                "converted": converted,
                "errors": errors
            }))
        }

        "scan_library" => {
            let roots: Vec<PathBuf> = args
                .get("roots")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow!("Missing required array argument 'roots'"))?
                .iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect();
            if roots.is_empty() {
                return Err(anyhow!("'roots' must contain at least one path"));
            }
            let db_path = db_path_from_args(&args, ctx);
            let mut cat = Catalog::open(&db_path)?;
            let summary = cat.scan_roots(&roots)?;
            let stats = cat.stats()?;
            Ok(json!({
                "db_path": db_path,
                "scan_summary": summary,
                "catalog_stats": stats
            }))
        }

        "catalog_stats" => {
            let db_path = db_path_from_args(&args, ctx);
            let cat = Catalog::open(&db_path)?;
            let stats = cat.stats()?;
            Ok(json!({
                "db_path": db_path,
                "stats": stats
            }))
        }

        "search_library" => {
            let db_path = db_path_from_args(&args, ctx);
            let cat = Catalog::open(&db_path)?;
            let filter = AssetFilter {
                query: opt_str(&args, "query").map(ToString::to_string),
                kind: opt_str(&args, "kind").map(parse_asset_kind).transpose()?,
                audio_role: opt_str(&args, "audio_role").map(parse_role).transpose()?,
                sound_character: opt_str(&args, "sound_character")
                    .map(parse_character)
                    .transpose()?,
                midi_role: opt_str(&args, "midi_role")
                    .map(parse_midi_role)
                    .transpose()?,
                min_bpm: args.get("min_bpm").and_then(Value::as_f64),
                max_bpm: args.get("max_bpm").and_then(Value::as_f64),
                note: opt_str(&args, "note").map(ToString::to_string),
                min_duration_secs: args.get("min_duration_secs").and_then(Value::as_f64),
                max_duration_secs: args.get("max_duration_secs").and_then(Value::as_f64),
                only_duplicates: args
                    .get("only_duplicates")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                limit: Some(
                    args.get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(50)
                        .clamp(1, 500) as usize,
                ),
            };
            let matches: Vec<CompactAsset> =
                cat.list_assets(&filter)?.into_iter().map(Into::into).collect();
            Ok(json!({
                "count": matches.len(),
                "assets": matches
            }))
        }

        "find_duplicates" => {
            let db_path = db_path_from_args(&args, ctx);
            let cat = Catalog::open(&db_path)?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 500) as usize;
            let groups = cat.duplicate_groups()?;
            let total_groups = groups.len();
            let total_reclaimable: u64 = groups.iter().map(|g| g.reclaimable_bytes).sum();
            let compact: Vec<Value> = groups
                .into_iter()
                .take(limit)
                .map(|g| {
                    json!({
                        "fingerprint": g.fingerprint,
                        "reclaimable_bytes": g.reclaimable_bytes,
                        "master": CompactAsset::from(g.master),
                        "duplicates": g.duplicates.into_iter().map(CompactAsset::from).collect::<Vec<_>>()
                    })
                })
                .collect();
            Ok(json!({
                "total_groups": total_groups,
                "total_reclaimable_bytes": total_reclaimable,
                "groups": compact
            }))
        }

        "plan_collation" | "execute_collation" => {
            let dry_run = name == "plan_collation";
            let db_path = db_path_from_args(&args, ctx);
            let dest = PathBuf::from(req_str(&args, "dest")?);
            let deduplicate = args
                .get("deduplicate")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let organize_by_taxonomy = args
                .get("organize_by_taxonomy")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let bundle_sfz = args
                .get("bundle_sfz")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let transcode_audio_profile = opt_str(&args, "profile")
                .map(resolve_profile)
                .transpose()?;

            let cfg = CollateConfig {
                dest_root: dest,
                deduplicate,
                organize_by_taxonomy,
                bundle_sfz,
                transcode_audio_profile,
                dry_run,
            };
            let cat = Catalog::open(&db_path)?;
            let plan = plan_collation(&cat, &cfg)?;
            if dry_run {
                Ok(json!({
                    "dry_run": true,
                    "dest_root": plan.dest_root,
                    "files_to_write": plan.files_to_write,
                    "sfz_packs_to_bundle": plan.sfz_packs_to_bundle,
                    "duplicates_skipped": plan.duplicates_skipped,
                    "bytes_to_write": plan.bytes_to_write,
                    "bytes_saved_by_dedup": plan.bytes_saved_by_dedup,
                    "category_counts": plan.category_counts,
                    "sample_actions": plan.actions.iter().take(25).collect::<Vec<_>>()
                }))
            } else {
                let manifest = execute_collation(&plan, &cfg)?;
                Ok(json!({
                    "dry_run": false,
                    "dest_root": manifest.plan.dest_root,
                    "manifest_path": manifest.manifest_path,
                    "written_count": manifest.written_count,
                    "sfz_samples_bundled": manifest.sfz_samples_bundled,
                    "duplicates_skipped": manifest.plan.duplicates_skipped,
                    "bytes_saved_by_dedup": manifest.plan.bytes_saved_by_dedup,
                    "error_count": manifest.error_count,
                    "errors": manifest.errors
                }))
            }
        }

        "inspect_or_extract_sf2" => {
            let input = Path::new(req_str(&args, "input")?);
            let info = inspect_sf2(input)?;
            if let Some(out_str) = opt_str(&args, "out") {
                let write_sfz = args
                    .get("write_sfz")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let report = extract_sf2(input, Path::new(out_str), write_sfz)?;
                Ok(json!({
                    "bank": info,
                    "extraction": report
                }))
            } else {
                Ok(serde_json::to_value(info)?)
            }
        }

        "inspect_or_bundle_sfz" => {
            let input = Path::new(req_str(&args, "input")?);
            if let Some(out_str) = opt_str(&args, "out") {
                let prof = opt_str(&args, "profile")
                    .map(resolve_profile)
                    .transpose()?;
                let report = bundle_sfz(input, Path::new(out_str), prof.as_ref())?;
                Ok(serde_json::to_value(report)?)
            } else {
                let insp = inspect_sfz(input)?;
                Ok(serde_json::to_value(insp)?)
            }
        }

        "ableton_inspect_or_export" => {
            let input = Path::new(req_str(&args, "input")?);
            let library_roots: Vec<PathBuf> = args
                .get("library_roots")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default();

            if let Some(out_str) = opt_str(&args, "out") {
                let prof = opt_str(&args, "profile")
                    .map(resolve_profile)
                    .transpose()?;
                let write_sfz = args
                    .get("write_sfz")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let report = export_ableton_samples(
                    input,
                    Path::new(out_str),
                    &library_roots,
                    prof.as_ref(),
                    write_sfz,
                )?;
                Ok(serde_json::to_value(report)?)
            } else {
                let insp = inspect_ableton_file(input, &library_roots)?;
                Ok(serde_json::to_value(insp)?)
            }
        }

        "ableton_build_drum_rack" => {
            let output_adg = Path::new(req_str(&args, "output_adg")?);
            let rack_name = opt_str(&args, "rack_name").unwrap_or("Toneloom Kit");
            let start_midi_note = args
                .get("start_midi_note")
                .and_then(Value::as_u64)
                .unwrap_or(36)
                .min(127) as u8;

            if let Some(arr) = args.get("sample_paths").and_then(Value::as_array) {
                let paths: Vec<PathBuf> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .collect();
                let report = build_ableton_drum_rack_from_files(
                    &paths,
                    output_adg,
                    rack_name,
                    start_midi_note,
                )?;
                Ok(serde_json::to_value(report)?)
            } else if let Some(dir) = opt_str(&args, "input_dir") {
                let report = build_ableton_drum_rack(
                    Path::new(dir),
                    output_adg,
                    rack_name,
                    start_midi_note,
                )?;
                Ok(serde_json::to_value(report)?)
            } else {
                Err(anyhow!(
                    "Provide either 'input_dir' or 'sample_paths' to build a Drum Rack"
                ))
            }
        }

        "inspect_midi" => {
            let path = Path::new(req_str(&args, "path")?);
            let info = inspect_midi(path)?;
            Ok(serde_json::to_value(info)?)
        }

        "ableton_export_midi" => {
            let input = Path::new(req_str(&args, "input")?);
            if let Some(out_str) = opt_str(&args, "out") {
                let rep = export_ableton_midi(input, Path::new(out_str))?;
                Ok(serde_json::to_value(rep)?)
            } else {
                let insp = inspect_ableton_midi_clips(input)?;
                Ok(serde_json::to_value(insp)?)
            }
        }

        "build_sample_chain" => {
            let output_wav = Path::new(req_str(&args, "output_wav")?);
            let prof_id = opt_str(&args, "profile").unwrap_or("wav-441-16");
            let profile = resolve_profile(prof_id)?;
            let layout = match opt_str(&args, "layout").unwrap_or("tight_with_cues") {
                "tight_with_cues" => ChainLayout::TightWithCues,
                "even_grid" => ChainLayout::EvenGrid,
                other => return Err(anyhow!("Invalid layout '{other}'")),
            };
            let gap_ms = args.get("gap_ms").and_then(Value::as_f64).unwrap_or(5.0);
            let pad_to_slot_count = args
                .get("pad_to_slot_count")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let write_sfz = args
                .get("write_sfz")
                .and_then(Value::as_bool)
                .unwrap_or(true);

            let files: Vec<PathBuf> =
                if let Some(arr) = args.get("sample_paths").and_then(Value::as_array) {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(PathBuf::from)
                        .collect()
                } else if let Some(dir) = opt_str(&args, "input_dir") {
                    let mut f = collect_audio_files(Path::new(dir));
                    f.sort();
                    f
                } else {
                    return Err(anyhow!(
                        "Provide either 'input_dir' or 'sample_paths' to build a sample chain"
                    ));
                };

            let rep = build_sample_chain(
                &files,
                output_wav,
                &profile,
                layout,
                gap_ms,
                pad_to_slot_count,
                write_sfz,
            )?;
            Ok(serde_json::to_value(rep)?)
        }

        "midi_to_sheet_music" => {
            let input = Path::new(req_str(&args, "input")?);
            let out = Path::new(req_str(&args, "out")?);
            let formats = parse_sheet_formats(&args)?;
            let opts = QuantizeOptions {
                grid_subdivision: args
                    .get("quantize_subdivision")
                    .and_then(Value::as_u64)
                    .unwrap_or(16) as u8,
                max_measures: args
                    .get("max_measures")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize),
            };
            let title = opt_str(&args, "title");
            let include_abc = args
                .get("include_abc_preview")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let score = score_from_midi_file(input, title, &opts)?;
            let mut rep = export_score(&score, out, None, &formats, include_abc)?;
            // Keep inline ABC preview concise for huge scores
            if let Some(ref mut abc) = rep.abc_preview
                && abc.len() > 4000
            {
                abc.truncate(4000);
                abc.push_str("\n% ... (truncated; see full .abc file on disk)");
            }
            Ok(serde_json::to_value(rep)?)
        }

        "ableton_to_sheet_music" => {
            let input = Path::new(req_str(&args, "input")?);
            let out = Path::new(req_str(&args, "out")?);
            let formats = parse_sheet_formats(&args)?;
            let opts = QuantizeOptions {
                grid_subdivision: args
                    .get("quantize_subdivision")
                    .and_then(Value::as_u64)
                    .unwrap_or(16) as u8,
                max_measures: args
                    .get("max_measures")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize),
            };
            let include_full_score = args
                .get("include_full_score")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let split_by_clip = args
                .get("split_by_clip")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rep = decompose_ableton_to_sheets(
                input,
                out,
                &formats,
                include_full_score,
                split_by_clip,
                &opts,
            )?;
            Ok(serde_json::to_value(rep)?)
        }

        other => Err(anyhow!("Unknown tool: '{other}'")),
    }
}
