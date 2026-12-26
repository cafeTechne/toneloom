use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use indicatif::{ProgressBar, ProgressStyle};
use toneloom_core::catalog::{AssetFilter, AssetKind, Catalog};
use toneloom_core::chain::{ChainLayout, build_sample_chain};
use toneloom_core::collate::{CollateConfig, execute_collation, plan_collation};
use toneloom_core::dsp::{ChannelMode, NormalizeMode};
use toneloom_core::formats::ableton::{
    build_ableton_drum_rack, decompose_ableton_to_sheets, export_ableton_midi,
    export_ableton_samples, inspect_ableton_file, inspect_ableton_midi_clips,
};
use toneloom_core::formats::midi::{MidiRole, inspect_midi};
use toneloom_core::formats::sf2::{extract_sf2, inspect_sf2};
use toneloom_core::formats::sfz::{bundle_sfz, inspect_sfz};
use toneloom_core::notation::{
    QuantizeOptions, SheetFormat, export_score, score_from_midi_file,
};
use toneloom_core::profiles::{
    ConvertOverrides, Severity, audit_path, builtin_profiles, collect_audio_files, convert_batch,
    resolve_profile,
};
use toneloom_core::riff::DitherMode;

#[derive(Parser)]
#[command(
    name = "toneloom",
    version,
    about = "Audio library unifier, preflight linter, mastering-grade converter, and Ableton / SF2 / SFZ / MIDI bridge"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List built-in target profiles
    Profiles {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Audit audio files or folders against a target profile
    Audit {
        /// Input file or directory
        input: PathBuf,
        /// Target profile ID or path to a custom .toml profile
        #[arg(short, long, default_value = "wav-441-16")]
        profile: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Batch-convert audio files using mastering-grade pure-Rust DSP
    Convert {
        /// Input file or directory
        input: PathBuf,
        /// Output directory
        #[arg(short, long)]
        out: PathBuf,
        /// Target profile ID or path to a custom .toml profile
        #[arg(short, long, default_value = "wav-441-16")]
        profile: String,
        /// Override target sample rate (Hz)
        #[arg(long)]
        sample_rate: Option<u32>,
        /// Override bit depth (16 or 24)
        #[arg(long)]
        bit_depth: Option<u16>,
        /// Override channel mode
        #[arg(long, value_enum)]
        channels: Option<CliChannelMode>,
        /// Override dithering mode
        #[arg(long, value_enum)]
        dither: Option<CliDitherMode>,
        /// Enable or disable zero-crossing silence trimming
        #[arg(long)]
        trim: Option<bool>,
        /// Override normalization mode
        #[arg(long, value_enum)]
        normalize: Option<CliNormalizeMode>,
        /// Override normalization target (dBFS or LUFS)
        #[arg(long)]
        target_db: Option<f64>,
    },
    /// Scan one or more folders/drives into a SQLite Toneloom catalog
    Scan {
        /// Path to the SQLite catalog database
        #[arg(long, default_value = "toneloom.db")]
        db: PathBuf,
        /// Source folders or drives to scan
        #[arg(required = true)]
        roots: Vec<PathBuf>,
    },
    /// Search assets indexed in a Toneloom catalog
    Search {
        /// Path to the SQLite catalog database
        #[arg(long, default_value = "toneloom.db")]
        db: PathBuf,
        /// Optional substring query (filename, path, note, kind)
        query: Option<String>,
        /// Filter by asset kind
        #[arg(long, value_enum)]
        kind: Option<CliAssetKind>,
        /// Filter MIDI files by musical role
        #[arg(long, value_enum)]
        midi_role: Option<CliMidiRole>,
        /// Filter by audio pitch or MIDI key prefix (e.g. C, F#, A4)
        #[arg(long)]
        note: Option<String>,
        /// Minimum BPM (for MIDI files)
        #[arg(long)]
        min_bpm: Option<f64>,
        /// Maximum BPM (for MIDI files)
        #[arg(long)]
        max_bpm: Option<f64>,
        /// Show only files belonging to duplicate groups
        #[arg(long)]
        duplicates: bool,
    },
    /// Inspect a MIDI file (BPM, key, role, polyphony, musical content hash)
    Midi {
        /// Input .mid / .midi file
        input: PathBuf,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Pack multiple audio samples into a cue-marked or evenly-spaced sample-chain WAV
    Chain {
        /// Input directory of audio samples
        input: PathBuf,
        /// Output .wav file path
        #[arg(short, long)]
        out: PathBuf,
        /// Target profile ID
        #[arg(short, long, default_value = "wav-441-16")]
        profile: String,
        /// Chain layout mode
        #[arg(long, value_enum, default_value = "tight")]
        layout: CliChainLayout,
        /// Silence gap between slices in milliseconds
        #[arg(long, default_value_t = 5.0)]
        gap_ms: f64,
        /// Optional slot count padding for even-grid chains (e.g. 16, 32, 64)
        #[arg(long)]
        slots: Option<usize>,
        /// Also generate an .sfz offset mapping file
        #[arg(long)]
        sfz: bool,
    },
    /// Show audio-content and file-hash duplicate groups in a catalog
    Dedup {
        /// Path to the SQLite catalog database
        #[arg(long, default_value = "toneloom.db")]
        db: PathBuf,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Safely collate cataloged assets onto a target hard drive (copy-first, deduplicated)
    Collate {
        /// Path to the SQLite catalog database
        #[arg(long, default_value = "toneloom.db")]
        db: PathBuf,
        /// Destination directory on your target drive
        #[arg(short, long)]
        dest: PathBuf,
        /// Preview plan without writing files
        #[arg(long)]
        dry_run: bool,
        /// Keep duplicates instead of selecting highest-quality masters
        #[arg(long)]
        keep_duplicates: bool,
        /// Flatten taxonomy into simple kind folders
        #[arg(long)]
        flat: bool,
        /// Disable automatic self-contained bundling of .sfz instruments with their samples
        #[arg(long)]
        no_bundle_sfz: bool,
        /// Optionally convert audio files through a target profile during collation
        #[arg(short, long)]
        profile: Option<String>,
    },
    /// Inspect or extract a SoundFont (.sf2) bank to WAVs (+ optional .sfz)
    ExtractSf2 {
        /// Input .sf2 file
        input: PathBuf,
        /// Output directory (if omitted, prints inspection summary only)
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Also generate an .sfz instrument mapping
        #[arg(long)]
        sfz: bool,
    },
    /// Inspect or bundle SFZ instruments
    Sfz {
        #[command(subcommand)]
        action: SfzAction,
    },
    /// Inspect, export samples from, or build Ableton Live (.als/.adg/.adv/.alc) assets
    Ableton {
        #[command(subcommand)]
        action: AbletonAction,
    },
    /// Convert MIDI or decompose Ableton Live Sets (.als/.alc) into sheet music (MusicXML, LilyPond, ABC, SVG, PDF, PNG)
    Sheet {
        #[command(subcommand)]
        action: SheetAction,
    },
}

#[derive(Subcommand)]
enum SheetAction {
    /// Convert a Standard MIDI File (.mid/.midi) into sheet music
    Midi {
        /// Input .mid / .midi file
        input: PathBuf,
        /// Output directory
        #[arg(short, long)]
        out: PathBuf,
        /// Comma-separated output formats: musicxml,ly,abc,svg,pdf,png
        #[arg(short, long, default_value = "musicxml,ly,abc,svg,pdf")]
        formats: String,
        /// Quantization grid per whole note (8 or 16)
        #[arg(long, default_value_t = 16)]
        quantize: u8,
        /// Optional maximum measures to render
        #[arg(long)]
        max_measures: Option<usize>,
        /// Optional score title override
        #[arg(long)]
        title: Option<String>,
    },
    /// Decompose an Ableton Live Set (.als) or Clip (.alc) into a full score + per-track/per-clip sheet music series
    Ableton {
        /// Input .als or .alc file
        input: PathBuf,
        /// Output directory for generated sheet music files
        #[arg(short, long)]
        out: PathBuf,
        /// Comma-separated output formats: musicxml,ly,abc,svg,pdf,png
        #[arg(short, long, default_value = "musicxml,ly,abc,svg,pdf")]
        formats: String,
        /// Quantization grid per whole note (8 or 16)
        #[arg(long, default_value_t = 16)]
        quantize: u8,
        /// Optional maximum measures per sheet
        #[arg(long)]
        max_measures: Option<usize>,
        /// Emit one sheet music file per clip instead of grouping by track
        #[arg(long)]
        split_by_clip: bool,
        /// Skip generating the combined full conductor score
        #[arg(long)]
        no_full_score: bool,
    },
}

#[derive(Subcommand)]
enum SfzAction {
    /// Inspect an .sfz file and report missing sample paths
    Inspect { input: PathBuf },
    /// Bundle an .sfz instrument and all its samples into a self-contained folder
    Bundle {
        input: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        /// Optional target profile to convert bundled samples
        #[arg(short, long)]
        profile: Option<String>,
    },
}

#[derive(Subcommand)]
enum AbletonAction {
    /// Inspect sample references and Drum Rack mappings inside .als/.adg/.adv/.alc
    Inspect {
        input: PathBuf,
        /// Additional Ableton User Library / Factory Packs directories to resolve relative paths
        #[arg(long)]
        library: Vec<PathBuf>,
    },
    /// Harvest and export samples referenced by an Ableton file or library folder
    Export {
        input: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long)]
        library: Vec<PathBuf>,
        /// Optional target profile to convert exported samples
        #[arg(short, long)]
        profile: Option<String>,
        /// Also generate an .sfz kit mapping
        #[arg(long)]
        sfz: bool,
    },
    /// Generate an Ableton Drum Rack (.adg) from a folder of audio samples
    BuildRack {
        /// Input directory containing drum/one-shot samples
        input: PathBuf,
        /// Output .adg file path
        #[arg(short, long)]
        out: PathBuf,
        /// Display name of the Drum Rack
        #[arg(long, default_value = "Toneloom Kit")]
        name: String,
        /// Starting MIDI note (default 36 = C1)
        #[arg(long, default_value_t = 36)]
        start_note: u8,
    },
    /// Extract MIDI clips from Ableton .als/.alc files into standard .mid files
    ExportMidi {
        /// Input .als/.alc file or folder
        input: PathBuf,
        /// Output directory for .mid files (omit to inspect clips only on a single file)
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum CliChannelMode {
    Preserve,
    MonoSum,
    MonoLeft,
    MonoRight,
    MonoSafe,
}

impl From<CliChannelMode> for ChannelMode {
    fn from(v: CliChannelMode) -> Self {
        match v {
            CliChannelMode::Preserve => ChannelMode::Preserve,
            CliChannelMode::MonoSum => ChannelMode::ForceMonoSum,
            CliChannelMode::MonoLeft => ChannelMode::ForceMonoLeft,
            CliChannelMode::MonoRight => ChannelMode::ForceMonoRight,
            CliChannelMode::MonoSafe => ChannelMode::MonoAutoSafe,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliDitherMode {
    None,
    Tpdf,
    NoiseShaped,
}

impl From<CliDitherMode> for DitherMode {
    fn from(v: CliDitherMode) -> Self {
        match v {
            CliDitherMode::None => DitherMode::None,
            CliDitherMode::Tpdf => DitherMode::Tpdf,
            CliDitherMode::NoiseShaped => DitherMode::TpdfNoiseShaped,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliNormalizeMode {
    None,
    Peak,
    Lufs,
}

impl From<CliNormalizeMode> for NormalizeMode {
    fn from(v: CliNormalizeMode) -> Self {
        match v {
            CliNormalizeMode::None => NormalizeMode::None,
            CliNormalizeMode::Peak => NormalizeMode::Peak,
            CliNormalizeMode::Lufs => NormalizeMode::Lufs,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliAssetKind {
    Audio,
    Midi,
    Sf2,
    Sfz,
    AbletonSet,
    AbletonRack,
    AbletonPreset,
    AbletonClip,
}

impl From<CliAssetKind> for AssetKind {
    fn from(v: CliAssetKind) -> Self {
        match v {
            CliAssetKind::Audio => AssetKind::Audio,
            CliAssetKind::Midi => AssetKind::Midi,
            CliAssetKind::Sf2 => AssetKind::Sf2,
            CliAssetKind::Sfz => AssetKind::Sfz,
            CliAssetKind::AbletonSet => AssetKind::AbletonSet,
            CliAssetKind::AbletonRack => AssetKind::AbletonRack,
            CliAssetKind::AbletonPreset => AssetKind::AbletonPreset,
            CliAssetKind::AbletonClip => AssetKind::AbletonClip,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliMidiRole {
    Drums,
    Bass,
    Chords,
    Melody,
    MultiTrack,
}

impl From<CliMidiRole> for MidiRole {
    fn from(v: CliMidiRole) -> Self {
        match v {
            CliMidiRole::Drums => MidiRole::Drums,
            CliMidiRole::Bass => MidiRole::Bass,
            CliMidiRole::Chords => MidiRole::Chords,
            CliMidiRole::Melody => MidiRole::Melody,
            CliMidiRole::MultiTrack => MidiRole::MultiTrack,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliChainLayout {
    Tight,
    Grid,
}

impl From<CliChainLayout> for ChainLayout {
    fn from(v: CliChainLayout) -> Self {
        match v {
            CliChainLayout::Tight => ChainLayout::TightWithCues,
            CliChainLayout::Grid => ChainLayout::EvenGrid,
        }
    }
}

fn spinner(msg: &str) -> ProgressBar {
    let pb = ProgressBar::new_spinner();
    pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.cyan} {msg}")
            .unwrap(),
    );
    pb.set_message(msg.to_string());
    pb.enable_steady_tick(std::time::Duration::from_millis(80));
    pb
}

fn main() -> Result<()> {
    // Exit cleanly without backtrace spam when stdout is piped to `head` or closed early.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info.to_string();
        if msg.contains("Broken pipe") {
            std::process::exit(0);
        }
        default_hook(info);
    }));

    let cli = Cli::parse();
    match cli.command {
        Commands::Profiles { json } => {
            let profiles = builtin_profiles();
            if json {
                println!("{}", serde_json::to_string_pretty(&profiles)?);
            } else {
                println!("{:<20} {:<10} {:<14} NAME", "ID", "CATEGORY", "FORMAT");
                println!("{}", "-".repeat(78));
                for p in profiles {
                    let fmt = format!("{}Hz/{}b", p.audio.target_sample_rate, p.audio.bit_depth);
                    println!("{:<20} {:<10} {:<14} {}", p.id, p.category, fmt, p.name);
                }
            }
        }
        Commands::Audit {
            input,
            profile,
            json,
        } => {
            let prof = resolve_profile(&profile)?;
            let pb = spinner("Auditing audio files...");
            let summary = audit_path(&input, &prof);
            pb.finish_and_clear();
            if json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                println!("Preflight Audit: {} ({})", summary.profile_name, summary.profile_id);
                println!(
                    "Files: {}  |  PASS: {}  WARN: {}  FAIL: {}",
                    summary.files.len(),
                    summary.pass_count,
                    summary.warn_count,
                    summary.fail_count
                );
                let est_mb = summary.total_estimated_bytes as f64 / (1024.0 * 1024.0);
                if let Some(budget) = summary.ram_budget_bytes {
                    let budget_mb = budget as f64 / (1024.0 * 1024.0);
                    let flag = if summary.ram_budget_exceeded { " [EXCEEDED]" } else { "" };
                    println!("Estimated RAM/Size: {est_mb:.2} MB / {budget_mb:.0} MB{flag}");
                } else {
                    println!("Estimated Output Size: {est_mb:.2} MB");
                }
                for f in &summary.files {
                    if f.status != Severity::Pass {
                        let badge = match f.status {
                            Severity::Pass => "PASS",
                            Severity::Warn => "WARN",
                            Severity::Fail => "FAIL",
                        };
                        println!("\n[{badge}] {}", f.path.display());
                        for item in &f.findings {
                            println!("  - ({}) {}", item.code, item.message);
                        }
                    }
                }
            }
        }
        Commands::Convert {
            input,
            out,
            profile,
            sample_rate,
            bit_depth,
            channels,
            dither,
            trim,
            normalize,
            target_db,
        } => {
            let prof = resolve_profile(&profile)?;
            let overrides = ConvertOverrides {
                sample_rate,
                bit_depth,
                channel_mode: channels.map(Into::into),
                dither: dither.map(Into::into),
                trim_silence: trim,
                normalize_mode: normalize.map(Into::into),
                normalize_target_db: target_db,
            };
            let pb = spinner("Converting audio files...");
            let results = convert_batch(&input, &out, &prof, &overrides);
            pb.finish_and_clear();
            let mut ok_count = 0usize;
            let mut err_count = 0usize;
            for r in results {
                match r {
                    Ok(conv) => {
                        ok_count += 1;
                        println!(
                            "OK  {} -> {} ({}Hz {}ch -> {}Hz {}ch, {:.1} LUFS)",
                            conv.input.display(),
                            conv.output.display(),
                            conv.before.sample_rate,
                            conv.before.channels,
                            conv.after.sample_rate,
                            conv.after.channels,
                            conv.after.integrated_lufs
                        );
                    }
                    Err(e) => {
                        err_count += 1;
                        eprintln!("ERR {e}");
                    }
                }
            }
            println!("\nConverted {ok_count} file(s), {err_count} error(s).");
        }
        Commands::Scan { db, roots } => {
            let mut cat = Catalog::open(&db)?;
            let pb = spinner("Scanning roots and analyzing audio/MIDI/instruments...");
            let summary = cat.scan_roots(&roots)?;
            pb.finish_and_clear();
            println!(
                "Scanned {} file(s) -> indexed {}, failed {} into {}",
                summary.discovered,
                summary.indexed,
                summary.failed,
                db.display()
            );
            for (kind, count) in &summary.by_kind {
                println!("  {:<16} {}", kind, count);
            }
            let stats = cat.stats()?;
            println!(
                "Catalog totals: {} assets ({:.2} MB), {} duplicate group(s) ({:.2} MB reclaimable)",
                stats.total_assets,
                stats.total_bytes as f64 / (1024.0 * 1024.0),
                stats.duplicate_groups,
                stats.reclaimable_bytes as f64 / (1024.0 * 1024.0)
            );
        }
        Commands::Search {
            db,
            query,
            kind,
            midi_role,
            note,
            min_bpm,
            max_bpm,
            duplicates,
        } => {
            let cat = Catalog::open(&db)?;
            let assets = cat.list_assets(&AssetFilter {
                query,
                kind: kind.map(Into::into),
                midi_role: midi_role.map(Into::into),
                note,
                min_bpm,
                max_bpm,
                only_duplicates: duplicates,
                ..Default::default()
            })?;
            println!("Found {} asset(s):", assets.len());
            for a in assets {
                let extra = match a.kind {
                    AssetKind::Audio => format!(
                        "{}Hz {}ch {:.2}s {:.1}LUFS {}",
                        a.sample_rate.unwrap_or(0),
                        a.channels.unwrap_or(0),
                        a.duration_secs.unwrap_or(0.0),
                        a.integrated_lufs.unwrap_or(-120.0),
                        a.estimated_note.as_deref().unwrap_or("-")
                    ),
                    AssetKind::Midi => format!(
                        "{:.0} BPM {} {}",
                        a.midi_bpm.unwrap_or(120.0),
                        a.midi_role.map(MidiRole::as_str).unwrap_or("-"),
                        a.midi_key.as_deref().unwrap_or("-")
                    ),
                    _ => format!("{:.1} KB", a.file_size as f64 / 1024.0),
                };
                println!("  [{:<13}] {:<36} {:<30} {}", a.kind.as_str(), a.filename, extra, a.path.display());
            }
        }
        Commands::Midi { input, json } => {
            let info = inspect_midi(&input)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!(
                    "MIDI: {} | role: {} | key: {} | BPM: {:.1} | notes: {} | polyphony: {} | tracks: {}",
                    input.display(),
                    info.role.as_str(),
                    info.estimated_key.as_deref().unwrap_or("-"),
                    info.bpm.unwrap_or(120.0),
                    info.note_count,
                    info.max_polyphony,
                    info.track_count
                );
                println!("  Musical fingerprint: {}", info.content_hash);
            }
        }
        Commands::Chain {
            input,
            out,
            profile,
            layout,
            gap_ms,
            slots,
            sfz,
        } => {
            let prof = resolve_profile(&profile)?;
            let mut files = collect_audio_files(&input);
            files.sort();
            let pb = spinner("Building sample chain...");
            let rep = build_sample_chain(&files, &out, &prof, layout.into(), gap_ms, slots, sfz)?;
            pb.finish_and_clear();
            println!(
                "Built sample chain ({} slices, {:.2}s, {}Hz/{}b {}ch) -> {}",
                rep.slices.len(),
                rep.duration_secs,
                rep.sample_rate,
                rep.bit_depth,
                rep.channels,
                rep.output_wav.display()
            );
            if let Some(p) = rep.sfz_path {
                println!("Generated SFZ: {}", p.display());
            }
        }
        Commands::Dedup { db, json } => {
            let cat = Catalog::open(&db)?;
            let groups = cat.duplicate_groups()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&groups)?);
            } else {
                let total_saved: u64 = groups.iter().map(|g| g.reclaimable_bytes).sum();
                println!(
                    "Duplicate groups: {} ({:.2} MB reclaimable)",
                    groups.len(),
                    total_saved as f64 / (1024.0 * 1024.0)
                );
                for g in groups {
                    println!(
                        "\nMASTER ({}b {}Hz): {}",
                        g.master.bit_depth.unwrap_or(0),
                        g.master.sample_rate.unwrap_or(0),
                        g.master.path.display()
                    );
                    for d in g.duplicates {
                        println!("  DUP: {}", d.path.display());
                    }
                }
            }
        }
        Commands::Collate {
            db,
            dest,
            dry_run,
            keep_duplicates,
            flat,
            no_bundle_sfz,
            profile,
        } => {
            let cat = Catalog::open(&db)?;
            let transcode_audio_profile = match profile {
                Some(ref p) => Some(resolve_profile(p)?),
                None => None,
            };
            let cfg = CollateConfig {
                dest_root: dest,
                deduplicate: !keep_duplicates,
                organize_by_taxonomy: !flat,
                bundle_sfz: !no_bundle_sfz,
                transcode_audio_profile,
                dry_run,
            };
            let plan = plan_collation(&cat, &cfg)?;
            println!(
                "Collation Plan -> {} (dry_run={})",
                plan.dest_root.display(),
                dry_run
            );
            println!(
                "  Files to write: {} ({:.2} MB) | SFZ packs to auto-bundle: {}",
                plan.files_to_write,
                plan.bytes_to_write as f64 / (1024.0 * 1024.0),
                plan.sfz_packs_to_bundle
            );
            println!(
                "  Duplicates skipped: {} ({:.2} MB saved)",
                plan.duplicates_skipped,
                plan.bytes_saved_by_dedup as f64 / (1024.0 * 1024.0)
            );
            for (cat_name, count) in &plan.category_counts {
                println!("    {:<30} {}", cat_name, count);
            }
            if !dry_run {
                let pb = spinner("Executing non-destructive collation...");
                let manifest = execute_collation(&plan, &cfg)?;
                pb.finish_and_clear();
                println!(
                    "Done: wrote {} item(s) ({} SFZ samples bundled), {} error(s). Manifest: {}",
                    manifest.written_count,
                    manifest.sfz_samples_bundled,
                    manifest.error_count,
                    manifest.manifest_path.display()
                );
            }
        }
        Commands::ExtractSf2 { input, out, sfz } => {
            let info = inspect_sf2(&input)?;
            println!(
                "SF2 Bank: {} | presets: {} | instruments: {} | samples: {} | 24-bit ext: {}",
                info.name,
                info.presets.len(),
                info.instruments.len(),
                info.samples.len(),
                info.has_24bit_extension
            );
            if let Some(out_dir) = out {
                let report = extract_sf2(&input, &out_dir, sfz)?;
                println!(
                    "Extracted {} WAV(s) to {} (skipped compressed: {})",
                    report.extracted_wavs.len(),
                    report.output_dir.display(),
                    report.skipped_compressed
                );
                if let Some(p) = report.sfz_path {
                    println!("Generated SFZ: {}", p.display());
                }
            }
        }
        Commands::Sfz { action } => match action {
            SfzAction::Inspect { input } => {
                let insp = inspect_sfz(&input)?;
                println!(
                    "SFZ: {} | regions: {} | resolved: {} | missing: {}",
                    insp.path.display(),
                    insp.regions.len(),
                    insp.resolved_count,
                    insp.missing_count
                );
                for r in insp.regions.iter().filter(|r| !r.exists) {
                    println!("  MISSING: {}", r.sample_raw);
                }
            }
            SfzAction::Bundle {
                input,
                out,
                profile,
            } => {
                let prof = match profile {
                    Some(ref p) => Some(resolve_profile(p)?),
                    None => None,
                };
                let report = bundle_sfz(&input, &out, prof.as_ref())?;
                println!(
                    "Bundled {} sample(s) (missing: {}) -> {}",
                    report.samples_bundled,
                    report.samples_missing,
                    report.output_sfz.display()
                );
            }
        },
        Commands::Ableton { action } => match action {
            AbletonAction::Inspect { input, library } => {
                let insp = inspect_ableton_file(&input, &library)?;
                println!(
                    "Ableton {} ({}) | refs: {} | resolved: {} | missing: {}",
                    insp.document_kind,
                    insp.creator.as_deref().unwrap_or("unknown"),
                    insp.references.len(),
                    insp.resolved_count,
                    insp.missing_count
                );
                for r in insp.references {
                    let status = if r.resolved_path.is_some() { "OK  " } else { "MISS" };
                    let note = r
                        .midi_note
                        .map(|n| format!("note={n}"))
                        .unwrap_or_else(|| "-".into());
                    let label = r
                        .pad_or_device_name
                        .or(r.relative_path)
                        .or(r.absolute_path)
                        .unwrap_or_default();
                    println!("  [{status}] {:<8} {}", note, label);
                }
            }
            AbletonAction::Export {
                input,
                out,
                library,
                profile,
                sfz,
            } => {
                let prof = match profile {
                    Some(ref p) => Some(resolve_profile(p)?),
                    None => None,
                };
                let report = export_ableton_samples(&input, &out, &library, prof.as_ref(), sfz)?;
                println!(
                    "Exported {} sample(s) to {} (missing refs: {})",
                    report.exported_files.len(),
                    report.output_dir.display(),
                    report.missing_references.len()
                );
                if let Some(p) = report.sfz_path {
                    println!("Generated SFZ: {}", p.display());
                }
            }
            AbletonAction::BuildRack {
                input,
                out,
                name,
                start_note,
            } => {
                let report = build_ableton_drum_rack(&input, &out, &name, start_note)?;
                println!(
                    "Built Ableton Drum Rack '{}' with {} pad(s) -> {}",
                    report.rack_name,
                    report.pad_count,
                    report.output_adg.display()
                );
            }
            AbletonAction::ExportMidi { input, out } => {
                if let Some(out_dir) = out {
                    let rep = export_ableton_midi(&input, &out_dir)?;
                    println!(
                        "Exported {} MIDI clip(s) ({} notes) -> {}",
                        rep.exported_midis.len(),
                        rep.total_notes,
                        rep.output_dir.display()
                    );
                } else {
                    let insp = inspect_ableton_midi_clips(&input)?;
                    println!(
                        "Ableton MIDI Clips in {} (BPM {:.1}): {} clip(s)",
                        insp.path.display(),
                        insp.bpm,
                        insp.clips.len()
                    );
                    for c in insp.clips {
                        println!(
                            "  - {} [track: {}] ({} notes, {:.1} beats)",
                            c.name,
                            c.track_name.as_deref().unwrap_or("-"),
                            c.note_count,
                            c.length_beats
                        );
                    }
                }
            }
        },
        Commands::Sheet { action } => match action {
            SheetAction::Midi {
                input,
                out,
                formats,
                quantize,
                max_measures,
                title,
            } => {
                let fmts: Vec<SheetFormat> = formats
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(SheetFormat::parse_str)
                    .collect::<toneloom_core::Result<_>>()?;
                let opts = QuantizeOptions {
                    grid_subdivision: quantize,
                    max_measures,
                };
                let score = score_from_midi_file(&input, title.as_deref(), &opts)?;
                let rep = export_score(&score, &out, None, &fmts, false)?;
                println!(
                    "Engraved '{}' ({} part(s), {} measure(s), {}, {:.0} BPM, {})",
                    rep.title, rep.part_count, rep.measure_count, rep.key, rep.bpm, rep.time_signature
                );
                for (fmt, path) in &rep.files {
                    println!("  [{fmt:<8}] {}", path.display());
                }
                for w in &rep.warnings {
                    eprintln!("  WARN: {w}");
                }
            }
            SheetAction::Ableton {
                input,
                out,
                formats,
                quantize,
                max_measures,
                split_by_clip,
                no_full_score,
            } => {
                let fmts: Vec<SheetFormat> = formats
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(SheetFormat::parse_str)
                    .collect::<toneloom_core::Result<_>>()?;
                let opts = QuantizeOptions {
                    grid_subdivision: quantize,
                    max_measures,
                };
                let rep = decompose_ableton_to_sheets(
                    &input,
                    &out,
                    &fmts,
                    !no_full_score,
                    split_by_clip,
                    &opts,
                )?;
                println!(
                    "Decomposed {} ({:.0} BPM, {}) into {} part sheet(s){}",
                    rep.source.display(),
                    rep.bpm,
                    rep.time_signature,
                    rep.part_sheets.len(),
                    if rep.full_score.is_some() {
                        " + full conductor score"
                    } else {
                        ""
                    }
                );
                if let Some(ref full) = rep.full_score {
                    println!("  Full Score: {}", full.title);
                    for (fmt, path) in &full.files {
                        println!("    [{fmt:<8}] {}", path.display());
                    }
                }
                for part in &rep.part_sheets {
                    println!("  Part: {} ({} measures)", part.title, part.measure_count);
                    for (fmt, path) in &part.files {
                        println!("    [{fmt:<8}] {}", path.display());
                    }
                }
            }
        },
    }
    Ok(())
}
